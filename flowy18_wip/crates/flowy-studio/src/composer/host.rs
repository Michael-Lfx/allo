//! Composer input-domain host: surface mode, completion trigger + search
//! lifecycle, token catalog, draft persistence, and submit transaction /
//! rollback.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use flowy_agent::{
    MAX_SKILL_INVOCATIONS, Model, PromptSubmission, SkillInvocationRef,
};
use flowy_ui::{InputContent, RichTextarea};
use gpui::{App, Entity, SharedString, Window};
use gpui_kit::base::input::TextareaState;

use crate::composer::attachment_tray::AttachmentTrayState;
use crate::composer::banners::{
    ActiveQuote, ActiveRevisionTarget, DraftRecoveryBannerSpec,
};
use crate::composer::draft_store::{
    ComposerDraftSnapshot, ComposerDraftStore, DraftAttachmentRecord,
    HOME_DRAFT_KEY,
};
use crate::composer::mention_search::{
    BuiltinSlashAction, ConversationThreadMentionSource,
    DeliverableArtifactMentionSource, DeliverableMentionSeed, MentionCandidate,
    MentionSearchMachine, MentionSource, ThreadMentionSeed,
    search_slash_candidates,
};
use crate::composer::submission_compiler::compile_prompt_submission;
use crate::composer::token_catalog::{
    ComposerTokenCatalog, ComposerTokenKind, ComposerTokenMetadata,
    TokenVisualAction, skill_token_metadata,
};
use crate::composer::trigger_machine::{
    TriggerKind, TriggerMatch, TriggerStateMachine,
};
use crate::ports::SkillChip;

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
    TokenActivated(TokenVisualAction),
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
    pub show_workspace_picker: bool,
    pub workspace_menu_open: bool,
    pub workspace_label: SharedString,
    pub workspace_full_path: Option<SharedString>,
    pub workspace_bound: bool,
    pub mention_workspace_root: Option<PathBuf>,
    pub installed_skills: Vec<SkillChip>,
    pub deliverables: Vec<DeliverableMentionSeed>,
    pub threads: Vec<ThreadMentionSeed>,
    pub(crate) active_quote: Option<ActiveQuote>,
    pub(crate) revision_target: Option<ActiveRevisionTarget>,
    pub(crate) draft_recovery: Option<DraftRecoveryBannerSpec>,
    pub add_menu_open: bool,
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

/// Outcome of inserting or deduplicating an inline Skill pill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillInsertOutcome {
    Inserted,
    FocusedExisting(String),
    LimitReached,
    DeferredByEditor,
    Failed,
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
            || {
                (
                    ComposerDraftStore::in_memory(),
                    crate::composer::draft_store::DraftLoadStatus::NotFound,
                )
            },
            ComposerDraftStore::load,
        );
        if let Some(root) = store_root
            && load_status
                != crate::composer::draft_store::DraftLoadStatus::CorruptRecovered
        {
            let (ref_ids, ref_paths) =
                draft_store.referenced_staging_ids_and_paths();
            let _ = crate::composer::staged_storage::gc_orphan_staged_files(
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
        if self.active_trigger.is_none() {
            return false;
        }
        let mut combined = workspace_files;
        combined.extend(
            self.mention_search
                .candidates()
                .iter()
                .filter(|item| {
                    item.category != crate::composer::mention_search::MentionCategory::WorkspaceFiles
                })
                .cloned(),
        );
        self.mention_search.apply_results(seq, combined)
    }

    #[must_use]
    pub const fn is_popup_open(&self) -> bool {
        self.active_trigger.is_some()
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
        self.active_draft_key = active_session_id
            .filter(|id| !id.is_empty())
            .map_or_else(|| HOME_DRAFT_KEY.to_owned(), str::to_owned);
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
                let deliverables = DeliverableArtifactMentionSource::new(
                    state.deliverables.clone(),
                );
                let threads =
                    ConversationThreadMentionSource::new(state.threads.clone());
                let sources: [&dyn MentionSource; 2] =
                    [&deliverables, &threads];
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
                let seq =
                    self.mention_search.begin_query(&matched.query, false);
                let results = search_slash_candidates(
                    &matched.query,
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

        if candidate.token_kind == ComposerTokenKind::Skill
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

    /// Returns unique mounted inline Skill IDs from `content` in document order.
    #[must_use]
    pub fn mounted_skill_ids(&self, content: &InputContent) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for span in content.tokens() {
            if let Some(id) =
                skill_id_for_token(span.token(), &self.token_catalog)
                && seen.insert(id.clone())
            {
                out.push(id);
            }
        }
        out
    }

    /// Shared inline Skill insertion path for `/` completion, `+` menu,
    /// Starters, and skill-launcher handoffs. Deduplicates by exact `skill_id`
    /// (focusing any existing pill instead of duplicating) and caps at
    /// `MAX_SKILL_INVOCATIONS` (`5`).
    pub fn insert_or_focus_skill(
        &mut self,
        skill: &SkillInvocationRef,
        replace_range: Option<Range<usize>>,
        prompt: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
    ) -> SkillInsertOutcome {
        let content = RichTextarea::read_content(prompt, cx);
        if let Some((token_id, existing_range)) = find_mounted_skill_span(
            &content,
            &self.token_catalog,
            &skill.skill_id,
        ) {
            let caret_after = existing_range.end..existing_range.end;
            if let Some(range) = replace_range {
                remove_byte_range_preserving_tokens(
                    prompt,
                    range,
                    Some(caret_after),
                    window,
                    cx,
                );
            } else {
                prompt.update(cx, |editor, cx| {
                    editor.set_selected_range(caret_after, cx);
                });
            }
            return SkillInsertOutcome::FocusedExisting(token_id);
        }

        if self.mounted_skill_ids(&content).len() >= MAX_SKILL_INVOCATIONS {
            if let Some(range) = replace_range {
                remove_byte_range_preserving_tokens(
                    prompt, range, None, window, cx,
                );
            }
            return SkillInsertOutcome::LimitReached;
        }

        let (token_id, meta) =
            skill_token_metadata(&skill.skill_id, &skill.display_label);
        let token = ComposerTokenCatalog::build_inline_token(&token_id, &meta);
        match RichTextarea::insert_token(
            prompt,
            replace_range,
            token,
            window,
            cx,
        ) {
            Ok(true) => {
                self.token_catalog.register(token_id, meta);
                SkillInsertOutcome::Inserted
            }
            Ok(false) => SkillInsertOutcome::DeferredByEditor,
            Err(err) => {
                tracing::debug!(
                    target: "flowy.composer",
                    error = ?err,
                    "inline skill token insertion skipped"
                );
                SkillInsertOutcome::Failed
            }
        }
    }

    /// Builds an [`InputContent`] pre-populated with a mounted Skill inline
    /// token followed by optional `prompt_body` (used for windowless queued
    /// handoffs like `new_task_with_installed_skill` and Home Starters).
    pub fn prepare_skill_prefill_content(
        &mut self,
        skill: &SkillChip,
        prompt_body: &str,
    ) -> InputContent {
        let (token_id, meta) = skill_token_metadata(&skill.id, &skill.title);
        let token = ComposerTokenCatalog::build_inline_token(&token_id, &meta);
        let canonical_len = meta.canonical_text.len();
        let text = if prompt_body.trim().is_empty() {
            format!("{} ", meta.canonical_text)
        } else {
            format!("{} {prompt_body}", meta.canonical_text)
        };
        self.token_catalog.register(token_id, meta);
        InputContent::new(text)
            .with_token(0..canonical_len, token)
            .unwrap_or_else(|_| InputContent::new(prompt_body.to_owned()))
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

    /// Clears persisted draft for the currently active draft key (`HomeDraft`
    /// or `ActiveChat` session id) using the single key source of truth.
    pub fn clear_active_draft(&mut self) {
        let key = self.active_draft_key.clone();
        self.clear_draft_for(&key);
    }

    /// Clears persisted draft for `key` (after a successful send or explicit
    /// `/clear`).
    pub fn clear_draft_for(&mut self, key: &str) {
        self.draft_store.remove(key);
        if key == self.active_draft_key {
            self.attachment_tray.clear();
        }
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

    /// Commits the in-flight submission transaction, optionally clearing its
    /// persisted draft slot when the user has not already started a newer
    /// follow-up draft while send was in flight.
    pub fn commit_submit_transaction(&mut self, clear_draft: bool) {
        if let Some(tx) = self.transaction.take()
            && clear_draft
        {
            self.clear_draft_for(&tx.draft_key);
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

    /// Rolls back a failed submission transaction, returning the saved content
    /// and quote so `StudioPanel` can restore the editor cleanly.
    pub fn rollback_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        let tx = self.transaction.take()?;
        self.attachment_tray.restore_records(&tx.attachments);
        Some(tx)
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

fn skill_id_for_token(
    token: &flowy_ui::InlineToken,
    catalog: &ComposerTokenCatalog,
) -> Option<String> {
    if let Some(meta) = catalog.get(token.id().as_ref()) {
        if meta.kind == ComposerTokenKind::Skill {
            return meta.skill.as_ref().map(|s| s.skill_id.clone()).or_else(
                || token.id().strip_prefix("skill:").map(str::to_owned),
            );
        }
        return None;
    }
    token.id().strip_prefix("skill:").map(str::to_owned)
}

fn find_mounted_skill_span(
    content: &InputContent,
    catalog: &ComposerTokenCatalog,
    target_skill_id: &str,
) -> Option<(String, Range<usize>)> {
    let target = target_skill_id.trim();
    content.tokens().iter().find_map(|span| {
        let id = skill_id_for_token(span.token(), catalog)?;
        (id == target).then(|| (span.token().id().to_string(), span.range()))
    })
}

fn remove_byte_range_preserving_tokens(
    prompt: &Entity<TextareaState>,
    remove_range: Range<usize>,
    focus_after: Option<Range<usize>>,
    window: &mut Window,
    cx: &mut App,
) {
    prompt.update(cx, |editor, cx| {
        let current = editor.content();
        let text = current.text();
        let start = remove_range.start.min(text.len());
        let end = remove_range.end.min(text.len());
        if start > end
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            return;
        }
        let delta = end - start;
        let mut next_text = String::with_capacity(text.len() - delta);
        next_text.push_str(&text[..start]);
        next_text.push_str(&text[end..]);

        let mut next_content = InputContent::new(next_text);
        for span in current.tokens() {
            let sr = span.range();
            if sr.end <= start {
                if let Ok(updated) =
                    next_content.clone().with_token(sr, span.token().clone())
                {
                    next_content = updated;
                }
            } else if sr.start >= end {
                let shifted = (sr.start - delta)..(sr.end - delta);
                if let Ok(updated) = next_content
                    .clone()
                    .with_token(shifted, span.token().clone())
                {
                    next_content = updated;
                }
            }
        }
        editor.set_value(next_content, window, cx);
        let sel = match focus_after {
            Some(target) => {
                if target.start >= end {
                    (target.start - delta)..(target.end - delta)
                } else {
                    target
                }
            }
            None => start..start,
        };
        editor.set_selected_range(sel, cx);
    });
}
