//! `ComposerHost` completion trigger evaluation, popup navigation/filtering,
//! directory drill-down, candidate acceptance, and inline skill mounting.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent::{PromptSubmission, SkillInvocationRef};
use flowy_studio_ports::SkillChip;
use flowy_ui::{InputContent, RichTextarea};
use gpui::{App, Entity, Window};
use gpui_kit::base::input::TextareaState;

use crate::completion::mention_search::{
    ConversationThreadMentionSource, DeliverableArtifactMentionSource,
    KnowledgeMentionSource, MentionCandidate, MentionFilterTab, MentionSource,
    OpusMentionSource, drillable_directory_text, search_slash_candidates,
};
use crate::completion::trigger_machine::TriggerKind;
use crate::context_chips::ContextChipKind;
use crate::input::inline_tokens::{
    ComposerTokenCatalog, SkillInsertOutcome,
    remove_byte_range_preserving_tokens, replace_byte_range_preserving_tokens,
};

use super::{
    CompletionAcceptOutcome, ComposerHost, ComposerSurfaceMode,
    ComposerViewState,
};

impl ComposerHost {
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
    pub fn cycle_popup_filter_tab(
        &mut self,
        has_knowledge: bool,
        has_opuses: bool,
    ) {
        if self.is_mention_popup_open() {
            self.mention_search
                .cycle_filter_tab(has_knowledge, has_opuses);
        }
    }

    /// Clamps the active filter tab if a catalog becomes empty while the
    /// `@` popover is open.
    pub fn clamp_popup_filter_tab(
        &mut self,
        has_knowledge: bool,
        has_opuses: bool,
    ) {
        if self.is_mention_popup_open() {
            self.mention_search
                .clamp_filter_tab(has_knowledge, has_opuses);
        }
    }

    /// Drills into a highlighted drillable workspace directory via `Tab`.
    ///
    /// Replaces the trigger span with `@<rel_dir>/` while keeping the popover
    /// open. Returns `false` for non-directory or non-drillable candidates so
    /// callers can confirm them as chips.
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

    /// Evaluates `@`/`/`/`$` triggers for the current editor content and caret.
    ///
    /// Populates immediate in-memory candidates and returns an optional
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
        let token_ranges: Vec<Range<usize>> = content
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
                self.mention_search.clamp_filter_tab(
                    !state.knowledge.is_empty(),
                    !state.opuses.is_empty(),
                );
                let deliverables = DeliverableArtifactMentionSource::new(
                    state.deliverables.clone(),
                );
                let threads =
                    ConversationThreadMentionSource::new(state.threads.clone());
                let knowledge =
                    KnowledgeMentionSource::new(Arc::clone(&state.knowledge));
                let opuses = OpusMentionSource::new(Arc::clone(&state.opuses));
                let sources: [&dyn MentionSource; 4] =
                    [&deliverables, &threads, &knowledge, &opuses];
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

    /// Active popup candidates for rendering.
    #[must_use]
    pub fn popup_candidates(&self) -> &[MentionCandidate] {
        self.mention_search.candidates()
    }
}
