//! Composer input-domain state machine: surface mode, completion trigger +
//! search lifecycle, inline token catalog delegation, draft persistence, and
//! submit transaction / rollback.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use flowy_agent::{Model, PromptSubmission, SkillInvocationRef};
use flowy_ui::{InputContent, ResolvedTheme, RichTextarea};
use gpui::{App, Entity, Rgba, SharedString, Window};
use gpui_kit::base::input::TextareaState;

use crate::composer::attachment_tray::AttachmentTrayState;
use crate::composer::banners::{
    ActiveRevisionTarget, DraftRecoveryBannerSpec, QueuedFollowupBannerItem,
};
use crate::composer::completion::mention_search::{
    BuiltinSlashAction, ConversationThreadMentionSource,
    DeliverableArtifactMentionSource, DeliverableMentionSeed,
    KnowledgeMentionSeed, KnowledgeMentionSource, MentionCandidate,
    MentionFilterTab, MentionSearchMachine, MentionSource, ThreadMentionSeed,
    drillable_directory_text, search_slash_candidates,
};
use crate::composer::completion::trigger_machine::{
    TriggerKind, TriggerMatch, TriggerStateMachine,
};
use crate::composer::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata, SkillInsertOutcome,
    remove_byte_range_preserving_tokens, replace_byte_range_preserving_tokens,
};
use crate::composer::persistence::draft_staging::gc_orphan_staged_files;
use crate::composer::persistence::draft_store::{
    ComposerDraftSnapshot, ComposerDraftStore, DraftAttachmentRecord,
    DraftLoadStatus, HOME_DRAFT_KEY,
};
use crate::composer::persistence::submission_compiler::compile_prompt_submission;
use crate::context_chips::{ContextChipAction, ContextChipKind};
use crate::ports::SkillChip;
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
    PreviewLocalFile(crate::panel::LocalFilePreviewRequest),
    /// User clicked the 16px context circular gauge to open read-only
    /// `Diagnostics -> Context` in the right drawer.
    OpenContextDiagnostics,
    /// User clicked Cancel on a queued Router follow-up in the composer banner.
    CancelQueuedFollowup(String),
    /// User clicked Edit / Pull-back on a queued Router follow-up to restore it
    /// into an empty composer for editing.
    PullBackQueuedFollowup(String),
}

/// Compact read-only context utilization snapshot rendered as a 16px circular
/// gauge next to the composer send button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextRingSnapshot {
    pub usage_pct: u8,
    pub used_tokens: u64,
    pub window_tokens: u64,
    pub accuracy: crate::ports::ContextAccuracy,
}

impl ContextRingSnapshot {
    #[must_use]
    pub const fn from_report(
        report: &crate::board::context_report::AgentContextReport,
    ) -> Self {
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
    pub sent_prompt_history: Arc<[String]>,
    pub(crate) active_quote: Option<ActiveQuote>,
    pub(crate) revision_target: Option<ActiveRevisionTarget>,
    pub(crate) draft_recovery: Option<DraftRecoveryBannerSpec>,
    pub(crate) queued_followups: Arc<[QueuedFollowupBannerItem]>,
    pub(crate) submission_pending: bool,
    pub add_menu_open: bool,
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
            sent_prompt_history: Arc::from([]),
            active_quote: None,
            revision_target: None,
            draft_recovery: None,
            queued_followups: Arc::from([]),
            submission_pending: false,
            add_menu_open: false,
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
    pub const fn surface_mode(&self) -> ComposerSurfaceMode {
        self.surface_mode
    }

    #[must_use]
    pub const fn token_catalog(&self) -> &ComposerTokenCatalog {
        &self.token_catalog
    }

    #[must_use]
    pub const fn mention_search(&self) -> &MentionSearchMachine {
        &self.mention_search
    }

    /// Applies debounced async workspace-file mention candidates for `seq`,
    /// preserving selection lock and rejecting stale responses.
    pub fn apply_async_workspace_mentions(
        &mut self,
        seq: u64,
        workspace_files: Vec<MentionCandidate>,
    ) -> bool {
        self.is_mention_popup_open()
            && self
                .mention_search
                .apply_workspace_results(seq, workspace_files)
    }

    #[must_use]
    pub const fn is_popup_open(&self) -> bool {
        self.active_trigger.is_some()
    }

    #[must_use]
    pub fn active_trigger_kind(&self) -> Option<TriggerKind> {
        self.active_trigger.as_ref().map(|t| t.kind)
    }

    #[must_use]
    pub fn is_mention_popup_open(&self) -> bool {
        self.active_trigger_kind()
            .is_some_and(TriggerKind::is_mention_search)
    }

    /// Selects a specific `@` mention category filter pill.
    pub fn set_popup_filter_tab(&mut self, tab: MentionFilterTab) {
        if self.is_mention_popup_open() {
            self.mention_search.set_filter_tab(tab);
        }
    }

    /// Cycles the active `@` mention category filter pill (`Ctrl+Tab`).
    pub fn cycle_popup_filter_tab(&mut self, has_knowledge: bool) {
        if self.is_mention_popup_open() {
            self.mention_search.cycle_filter_tab(has_knowledge);
        }
    }

    /// Clamps the active filter tab if the knowledge catalog becomes empty while
    /// the `@` popover is open.
    pub fn clamp_popup_filter_tab(&mut self, has_knowledge: bool) {
        if self.is_mention_popup_open() {
            self.mention_search.clamp_filter_tab(has_knowledge);
        }
    }

    /// If the currently highlighted `@` candidate is a drillable workspace
    /// directory, drills into it by replacing the trigger span with `@<rel_dir>/`
    /// while keeping the popover open. Returns `false` for non-directory or
    /// non-drillable candidates so callers can confirm them as chips.
    pub fn drill_down_selected_directory(
        &self,
        prompt: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(active) = self.active_trigger.as_ref() else {
            return false;
        };
        let Some(candidate) = self.mention_search.selected_candidate() else {
            return false;
        };
        let Some(drill_text) = drillable_directory_text(active.kind, candidate)
        else {
            return false;
        };
        replace_byte_range_preserving_tokens(
            prompt,
            active.replace_range.clone(),
            &drill_text,
            None,
            window,
            cx,
        )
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

    /// Evaluates `@`/`/`/`$` triggers for the current editor content and caret,
    /// populating immediate in-memory candidates and returning an optional
    /// `(query_seq, workspace_root, query)` tuple when a debounced background
    /// workspace-file scan should run.
    pub fn evaluate_completion(
        &mut self,
        content: &InputContent,
        caret_byte: usize,
        state: &ComposerViewState,
        new_cmd_label: &str,
        clear_cmd_label: &str,
    ) -> (bool, Option<(u64, PathBuf, String)>) {
        let token_ranges: Vec<std::ops::Range<usize>> = content
            .tokens()
            .iter()
            .map(flowy_ui::InlineTokenSpan::range)
            .collect();
        let next_trigger = self.trigger_machine.evaluate(
            content.text(),
            caret_byte,
            &token_ranges,
        );
        let Some(matched) = next_trigger else {
            let was_open = self.active_trigger.is_some();
            self.active_trigger = None;
            self.mention_search.clear();
            return (was_open, None);
        };

        let show_guide = matched.kind.is_mention_search()
            && self.surface_mode == ComposerSurfaceMode::HomeDraft
            && state.mention_workspace_root.is_none();

        let mut pending_workspace_scan = None;
        match matched.kind {
            TriggerKind::Mention | TriggerKind::DollarAlias => {
                self.mention_search
                    .clamp_filter_tab(!state.knowledge.is_empty());
                let deliverables = DeliverableArtifactMentionSource::new(
                    state.deliverables.clone(),
                );
                let threads =
                    ConversationThreadMentionSource::new(state.threads.clone());
                let knowledge =
                    KnowledgeMentionSource::new(Arc::clone(&state.knowledge));
                let sources: [&dyn MentionSource; 3] =
                    [&deliverables, &threads, &knowledge];
                let seq = self.mention_search.search_sources_sync(
                    &matched.query,
                    show_guide,
                    &sources,
                    6,
                );
                if let Some(root) = state.mention_workspace_root.clone() {
                    pending_workspace_scan =
                        Some((seq, root, matched.query.clone()));
                }
            }
            TriggerKind::Slash => {
                self.mention_search.set_filter_tab(MentionFilterTab::All);
                let seq =
                    self.mention_search.begin_query(&matched.query, false);
                let results = search_slash_candidates(
                    &matched.query,
                    matched.at_prompt_start,
                    &state.installed_skills,
                    new_cmd_label,
                    clear_cmd_label,
                );
                let _ = self.mention_search.apply_results(seq, results);
            }
        }
        self.active_trigger = Some(matched);
        (true, pending_workspace_scan)
    }

    pub fn move_popup_selection(&mut self, delta: isize) {
        self.mention_search.move_selection(delta);
    }

    pub fn select_popup_index(&mut self, index: usize) {
        self.mention_search.select_index(index);
    }

    /// Dismisses the active popup via `Esc`, recording trigger dismissal memory
    /// so continued typing on the same sigil will not immediately reopen it.
    pub fn dismiss_popup(&mut self) {
        if let Some(active) = self.active_trigger.take() {
            self.trigger_machine.dismiss(&active);
        }
        self.mention_search.clear();
    }

    /// Clears `Esc` dismissal memory so an explicit trigger action (e.g.
    /// `+ -> Mention context`) can reopen completion at the current sigil.
    pub const fn reset_trigger_dismissal(&mut self) {
        self.trigger_machine.reset();
    }

    /// Closes the popup without recording `Esc` dismissal (for example when a
    /// candidate was accepted or focus moved to another panel).
    pub fn close_popup(&mut self) {
        self.active_trigger = None;
        self.mention_search.clear();
    }

    /// Accepts the selected candidate (or `explicit_index` from a click) and
    /// replaces the active trigger span with an atomic [`flowy_ui::InlineToken`].
    pub fn accept_completion(
        &mut self,
        explicit_index: Option<usize>,
        prompt: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<CompletionAcceptOutcome> {
        let active = self.active_trigger.clone()?;
        let candidate = match explicit_index {
            Some(idx) => self.mention_search.candidates().get(idx).cloned(),
            None => self.mention_search.selected_candidate().cloned(),
        }?;

        if let Some(action) = candidate.builtin_action {
            remove_byte_range_preserving_tokens(
                prompt,
                active.replace_range,
                None,
                window,
                cx,
            );
            self.close_popup();
            return Some(CompletionAcceptOutcome::BuiltinAction(action));
        }

        if candidate.token_kind == ContextChipKind::Skill
            && let Some(skill) = &candidate.skill
        {
            return match self.insert_or_focus_skill(
                skill,
                Some(active.replace_range),
                prompt,
                window,
                cx,
            ) {
                SkillInsertOutcome::Inserted => {
                    self.close_popup();
                    Some(CompletionAcceptOutcome::InsertedToken)
                }
                SkillInsertOutcome::FocusedExisting(token_id) => {
                    self.close_popup();
                    Some(CompletionAcceptOutcome::FocusedExistingSkill(
                        token_id,
                    ))
                }
                SkillInsertOutcome::LimitReached => {
                    self.close_popup();
                    Some(CompletionAcceptOutcome::SkillLimitReached)
                }
                SkillInsertOutcome::DeferredByEditor => {
                    Some(CompletionAcceptOutcome::DeferredByEditor)
                }
                SkillInsertOutcome::Failed => {
                    self.close_popup();
                    None
                }
            };
        }

        let meta = candidate.to_token_metadata();
        let token =
            ComposerTokenCatalog::build_inline_token(&candidate.id, &meta);
        match RichTextarea::insert_token(
            prompt,
            Some(active.replace_range),
            token,
            window,
            cx,
        ) {
            Ok(true) => {
                self.token_catalog.register(candidate.id, meta);
                self.close_popup();
                Some(CompletionAcceptOutcome::InsertedToken)
            }
            Ok(false) => Some(CompletionAcceptOutcome::DeferredByEditor),
            Err(err) => {
                tracing::debug!(
                    target: "flowy.composer",
                    error = ?err,
                    "inline token insertion skipped for stale trigger range"
                );
                self.close_popup();
                None
            }
        }
    }

    /// Returns unique mounted inline Skill IDs from `tokens` in document order.
    #[must_use]
    pub fn mounted_skill_ids(
        &self,
        tokens: &[flowy_ui::InlineTokenSpan],
    ) -> Vec<String> {
        self.token_catalog.mounted_skill_ids(tokens)
    }

    /// Shared inline Skill insertion path for `/` completion, `+` menu,
    /// Starters, and skill-launcher handoffs.
    pub fn insert_or_focus_skill(
        &mut self,
        skill: &SkillInvocationRef,
        replace_range: Option<Range<usize>>,
        prompt: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> SkillInsertOutcome {
        self.token_catalog.insert_or_focus_skill(
            skill,
            replace_range,
            prompt,
            window,
            cx,
        )
    }

    /// Builds an [`InputContent`] pre-populated with a mounted Skill inline
    /// token followed by optional `prompt_body`.
    pub fn prepare_skill_prefill_content(
        &mut self,
        skill: &SkillChip,
        prompt_body: &str,
    ) -> InputContent {
        self.token_catalog
            .prepare_skill_prefill_content(skill, prompt_body)
    }

    pub fn prepare_submission_prefill_content(
        &mut self,
        fallback_text: &str,
        submission: Option<&PromptSubmission>,
        pasted_label: &str,
    ) -> InputContent {
        self.token_catalog.prepare_submission_prefill_content(
            fallback_text,
            submission,
            pasted_label,
        )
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

    /// Compiles current [`InputContent`] and valid tray attachments into a
    /// structured [`PromptSubmission`].
    #[must_use]
    pub fn compile_submission(
        &self,
        content: &InputContent,
        active_quote: Option<&ActiveQuote>,
    ) -> PromptSubmission {
        let valid_attachments = self.attachment_tray.valid_attachments();
        compile_prompt_submission(
            content,
            &self.token_catalog,
            active_quote,
            &valid_attachments,
        )
    }

    /// Records a draft edit in memory and marks the store dirty for debounced
    /// persistence (`300ms`).
    pub fn record_draft_edit(
        &mut self,
        content: &InputContent,
        active_quote: Option<ActiveQuote>,
    ) {
        self.token_catalog.prune_for_content(content, 64);
        let snapshot = ComposerDraftSnapshot::from_parts(
            content,
            &self.token_catalog,
            active_quote,
            self.attachment_tray.to_draft_records(),
        );
        self.draft_store
            .upsert(self.active_draft_key.clone(), snapshot);
        self.edited_under_active_key = true;
        self.draft_dirty = true;
    }

    /// Flushes pending draft changes atomically to disk if dirty.
    pub fn flush_drafts(&mut self) {
        if !self.draft_dirty {
            return;
        }
        if let Err(err) = self.draft_store.save() {
            tracing::warn!(
                target: "flowy.composer",
                error = %err,
                "failed saving composer_drafts.json"
            );
        } else {
            self.draft_dirty = false;
        }
    }

    /// Returns the persisted Chat draft for `session_id` (if non-empty) and
    /// restores its token metadata and attachments into the host.
    #[must_use]
    pub fn restore_chat_draft(
        &mut self,
        session_id: &str,
    ) -> Option<(InputContent, Option<ActiveQuote>)> {
        let snapshot = self.draft_store.chat_draft_for(session_id)?.clone();
        let content = snapshot.restore_into_content(&mut self.token_catalog);
        self.attachment_tray.restore_records(&snapshot.attachments);
        Some((content, snapshot.active_quote))
    }

    #[must_use]
    pub fn recoverable_home_draft(&self) -> Option<&ComposerDraftSnapshot> {
        self.draft_store.recoverable_home_draft()
    }

    pub fn restore_home_draft(
        &mut self,
    ) -> Option<(InputContent, Option<ActiveQuote>)> {
        let snapshot = self.draft_store.recoverable_home_draft()?.clone();
        let content = snapshot.restore_into_content(&mut self.token_catalog);
        self.attachment_tray.restore_records(&snapshot.attachments);
        Some((content, snapshot.active_quote))
    }

    pub fn dismiss_home_draft(&mut self) {
        self.draft_store.remove(HOME_DRAFT_KEY);
        self.draft_dirty = true;
        self.flush_drafts();
    }

    pub fn remove_token_range(
        prompt: &Entity<TextareaState>,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        remove_byte_range_preserving_tokens(prompt, range, None, window, cx);
    }

    /// Clears persisted draft, live attachment tray, and popup state for the
    /// currently active draft key (explicit `/clear`).
    pub fn clear_active_draft(&mut self) {
        self.draft_store.remove(&self.active_draft_key);
        self.attachment_tray.clear();
        self.draft_dirty = true;
        self.trigger_machine.reset();
        self.close_popup();
    }

    /// Begins a submission transaction so a failed handoff can roll back exact
    /// content + tokens + quote + attachments cleanly.
    pub fn begin_submit_transaction(
        &mut self,
        content: InputContent,
        active_quote: Option<ActiveQuote>,
    ) {
        self.send_launch_epoch = self.send_launch_epoch.wrapping_add(1);
        self.last_sent_at = Some(Instant::now());
        self.transaction = Some(PendingSubmitTransaction {
            content,
            active_quote,
            attachments: self.attachment_tray.to_draft_records(),
            draft_key: self.active_draft_key.clone(),
        });
    }

    /// Commits the in-flight submission transaction according to `disposition`.
    pub fn commit_submit_transaction(
        &mut self,
        disposition: SubmitCommitDisposition<'_>,
    ) {
        let Some(tx) = self.transaction.take() else {
            return;
        };
        let submitted_keys: Vec<String> = tx
            .attachments
            .iter()
            .map(|rec| {
                crate::ports::canonical_path_key(&rec.path.to_string_lossy())
            })
            .filter(|k| !k.is_empty())
            .collect();
        match disposition {
            SubmitCommitDisposition::ClearActiveSession => {
                self.draft_store.remove(&tx.draft_key);
                self.draft_store.remove(&self.active_draft_key);
                for key in &submitted_keys {
                    self.attachment_tray.remove(key);
                }
                if !self.attachment_tray.is_empty() {
                    let snapshot = ComposerDraftSnapshot::from_parts(
                        &InputContent::new(""),
                        &self.token_catalog,
                        None,
                        self.attachment_tray.to_draft_records(),
                    );
                    self.draft_store
                        .upsert(self.active_draft_key.clone(), snapshot);
                }
                self.draft_dirty = true;
                self.trigger_machine.reset();
                self.close_popup();
            }
            SubmitCommitDisposition::PreserveFollowUp => {
                for key in &submitted_keys {
                    self.attachment_tray.remove(key);
                }
                if tx.draft_key == HOME_DRAFT_KEY
                    && self.active_draft_key != HOME_DRAFT_KEY
                    && let Some(home_snap) =
                        self.draft_store.take(HOME_DRAFT_KEY)
                {
                    if !self.edited_under_active_key
                        && self
                            .draft_store
                            .chat_draft_for(&self.active_draft_key)
                            .is_none()
                        && (home_snap.text.trim() != tx.content.text().trim()
                            || home_snap.active_quote != tx.active_quote)
                    {
                        self.draft_store
                            .upsert(self.active_draft_key.clone(), home_snap);
                    }
                    self.draft_dirty = true;
                }
                if !submitted_keys.is_empty()
                    && self.draft_store.prune_attachments(
                        &self.active_draft_key,
                        &submitted_keys,
                    )
                {
                    self.draft_dirty = true;
                }
            }
            SubmitCommitDisposition::ClearBackgroundSession {
                submitted_session_id,
                active_session_id,
            } => {
                let keep_key = active_session_id
                    .filter(|id| !id.is_empty())
                    .unwrap_or(HOME_DRAFT_KEY);
                if tx.draft_key != keep_key {
                    self.draft_store.remove(&tx.draft_key);
                }
                if !submitted_session_id.is_empty()
                    && submitted_session_id != keep_key
                {
                    self.draft_store.remove(submitted_session_id);
                }
                self.draft_dirty = true;
            }
        }
        if self.draft_dirty {
            self.flush_drafts();
        }
    }

    #[cfg(test)]
    pub const fn token_catalog_mut(&mut self) -> &mut ComposerTokenCatalog {
        &mut self.token_catalog
    }

    #[cfg(test)]
    #[must_use]
    pub const fn has_pending_transaction(&self) -> bool {
        self.transaction.is_some()
    }

    /// Rolls back a failed submission transaction on the active context,
    /// restoring its saved attachments into the live tray.
    pub fn rollback_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        let tx = self.transaction.take()?;
        self.attachment_tray.restore_records(&tx.attachments);
        Some(tx)
    }

    /// Discards an invalidated or superseded submission transaction without
    /// touching the current session's live attachment tray.
    pub const fn discard_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.transaction.take()
    }

    /// Whether the `STOP_AFTER_SEND_GUARD` (`400ms`) window is still active.
    #[must_use]
    pub fn within_stop_after_send_guard(&self) -> bool {
        self.last_sent_at.is_some_and(|sent| {
            sent.elapsed() < flowy_ui::motion::STOP_AFTER_SEND_GUARD
        })
    }

    /// Active popup candidates for rendering.
    #[must_use]
    pub fn popup_candidates(&self) -> &[MentionCandidate] {
        self.mention_search.candidates()
    }
}
