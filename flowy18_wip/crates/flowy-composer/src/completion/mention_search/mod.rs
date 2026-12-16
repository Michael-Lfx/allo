//! `@` mention search engine, extensible [`MentionSource`] trait, four
//! first-party sources (`WorkspaceFiles`, `DeliverableArtifacts`,
//! `ConversationThreads`, `KnowledgeEntries`), slash catalog matching, debounce
//! sequence tracking, stale-result selection lock, and Home unbound-workspace
//! guide row support.

mod slash;
mod sources;
#[cfg(test)]
mod tests;

use std::path::Path;

use flowy_agent::{ContextReference, SkillInvocationRef};

use crate::context_chips::ContextChipKind;
use crate::input::inline_tokens::ComposerTokenMetadata;

pub use slash::search_slash_candidates;
pub use sources::{
    ConversationThreadMentionSource, DeliverableArtifactMentionSource,
    DeliverableMentionSeed, KnowledgeMentionSeed, KnowledgeMentionSource,
    OpusMentionSeed, OpusMentionSource, ThreadMentionSeed,
    WorkspaceFileMentionSource, drillable_directory_text,
};

/// Debounce window (milliseconds) for asynchronous workspace mention queries.
pub const MENTION_SEARCH_DEBOUNCE_MS: u64 = 90;

/// Grouping category displayed in the `@` mention popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MentionCategory {
    WorkspaceFiles,
    DeliverableArtifacts,
    ConversationThreads,
    KnowledgeEntries,
    Opus,
    /// Reserved extension point for Slice 3/4 connector & MCP resources.
    #[cfg_attr(
        not(any(test, feature = "test-support")),
        expect(
            dead_code,
            reason = "reserved extension point for Slice 3/4 connector and MCP resources"
        )
    )]
    ConnectorResources,
    SlashSkill,
    SlashCommand,
}

impl MentionCategory {
    #[must_use]
    pub const fn heading_i18n_key(self) -> &'static str {
        match self {
            Self::WorkspaceFiles => "composer.mention_group_files",
            Self::DeliverableArtifacts => "composer.mention_group_deliverables",
            Self::ConversationThreads => "composer.mention_group_threads",
            Self::KnowledgeEntries => "composer.mention_group_knowledge",
            Self::Opus => "composer.mention_group_opus",
            Self::ConnectorResources => "composer.add_connectors_heading",
            Self::SlashSkill => "composer.add_skills_heading",
            Self::SlashCommand => "composer.slash_group_commands",
        }
    }
}

/// Interactive category filter pill bar shown at the top of the `@` popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MentionFilterTab {
    #[default]
    All,
    Files,
    Deliverables,
    Threads,
    Knowledge,
    Opus,
}

impl MentionFilterTab {
    #[must_use]
    pub const fn label_i18n_key(self) -> &'static str {
        match self {
            Self::All => "composer.mention_tab_all",
            Self::Files => "composer.mention_tab_files",
            Self::Deliverables => "composer.mention_tab_deliverables",
            Self::Threads => "composer.mention_tab_threads",
            Self::Knowledge => "composer.mention_tab_knowledge",
            Self::Opus => "composer.mention_tab_opus",
        }
    }

    #[must_use]
    pub const fn matches_category(self, category: MentionCategory) -> bool {
        match self {
            Self::All => true,
            Self::Files => matches!(category, MentionCategory::WorkspaceFiles),
            Self::Deliverables => {
                matches!(category, MentionCategory::DeliverableArtifacts)
            }
            Self::Threads => {
                matches!(category, MentionCategory::ConversationThreads)
            }
            Self::Knowledge => {
                matches!(category, MentionCategory::KnowledgeEntries)
            }
            Self::Opus => matches!(category, MentionCategory::Opus),
        }
    }

    /// Returns visible tabs in display order. Knowledge and opus tabs stay
    /// hidden until the host has something to list.
    #[must_use]
    pub const fn visible_tabs(
        has_knowledge: bool,
        has_opuses: bool,
    ) -> &'static [Self] {
        match (has_knowledge, has_opuses) {
            (true, true) => &[
                Self::All,
                Self::Files,
                Self::Deliverables,
                Self::Threads,
                Self::Knowledge,
                Self::Opus,
            ],
            (true, false) => &[
                Self::All,
                Self::Files,
                Self::Deliverables,
                Self::Threads,
                Self::Knowledge,
            ],
            (false, true) => &[
                Self::All,
                Self::Files,
                Self::Deliverables,
                Self::Threads,
                Self::Opus,
            ],
            (false, false) => {
                &[Self::All, Self::Files, Self::Deliverables, Self::Threads]
            }
        }
    }
}

/// Built-in `/` action when a candidate represents a command rather than a token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinSlashAction {
    NewTask,
    ClearDraft,
}

/// One selectable completion candidate shown in the `@`/`/` caret popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionCandidate {
    /// Stable identity preserved across async search refreshes for selection lock.
    pub id: String,
    pub category: MentionCategory,
    pub title: String,
    pub hint: Option<String>,
    pub subtitle: Option<String>,
    pub token_kind: ContextChipKind,
    pub display_label: String,
    pub canonical_text: String,
    pub reference: Option<ContextReference>,
    pub skill: Option<SkillInvocationRef>,
    pub builtin_action: Option<BuiltinSlashAction>,
}

impl MentionCandidate {
    #[must_use]
    pub fn to_token_metadata(&self) -> ComposerTokenMetadata {
        ComposerTokenMetadata {
            kind: self.token_kind,
            display_label: self.display_label.clone(),
            canonical_text: self.canonical_text.clone(),
            skill: self.skill.clone(),
            reference: self.reference.clone(),
            attachment: None,
        }
    }
}

/// Pluggable data source powering `@` mention search.
pub trait MentionSource: Send + Sync {
    fn category(&self) -> MentionCategory;
    fn search(&self, query: &str, limit: usize) -> Vec<MentionCandidate>;
}

/// Pure-Rust mention search coordinator with sequence ordering, category
/// filtering, Home unbound-workspace guide state, and stale-result selection lock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MentionSearchMachine {
    query_seq: u64,
    active_query: String,
    raw_candidates: Vec<MentionCandidate>,
    candidates: Vec<MentionCandidate>,
    filter_tab: MentionFilterTab,
    selected_index: usize,
    locked_selection_id: Option<String>,
    user_navigated: bool,
    show_bind_workspace_guide: bool,
}

impl MentionSearchMachine {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn candidates(&self) -> &[MentionCandidate] {
        &self.candidates
    }

    #[must_use]
    pub const fn filter_tab(&self) -> MentionFilterTab {
        self.filter_tab
    }

    #[must_use]
    pub const fn selected_index(&self) -> usize {
        self.selected_index
    }

    #[must_use]
    pub fn selected_candidate(&self) -> Option<&MentionCandidate> {
        self.candidates.get(self.selected_index)
    }

    #[must_use]
    pub const fn show_bind_workspace_guide(&self) -> bool {
        self.show_bind_workspace_guide
            && matches!(
                self.filter_tab,
                MentionFilterTab::All | MentionFilterTab::Files
            )
    }

    /// Updates the active `@` category filter tab and re-projects visible
    /// candidates immediately without discarding async workspace results.
    pub fn set_filter_tab(&mut self, tab: MentionFilterTab) {
        if self.filter_tab == tab {
            return;
        }
        self.filter_tab = tab;
        self.reproject_filtered();
    }

    /// Cycles to the next visible `@` category filter tab (`Ctrl+Tab`).
    pub fn cycle_filter_tab(&mut self, has_knowledge: bool, has_opuses: bool) {
        let tabs = MentionFilterTab::visible_tabs(has_knowledge, has_opuses);
        let cur = tabs.iter().position(|t| *t == self.filter_tab).unwrap_or(0);
        let next = tabs[(cur + 1) % tabs.len()];
        self.set_filter_tab(next);
    }

    /// Resets a tab whose catalog disappeared while the popover is open.
    pub fn clamp_filter_tab(&mut self, has_knowledge: bool, has_opuses: bool) {
        let hidden = (!has_knowledge
            && self.filter_tab == MentionFilterTab::Knowledge)
            || (!has_opuses && self.filter_tab == MentionFilterTab::Opus);
        if hidden {
            self.set_filter_tab(MentionFilterTab::All);
        }
    }

    fn reproject_filtered(&mut self) {
        self.candidates = self
            .raw_candidates
            .iter()
            .filter(|item| self.filter_tab.matches_category(item.category))
            .cloned()
            .collect();
        if self.candidates.is_empty() {
            self.selected_index = 0;
            self.locked_selection_id = None;
            return;
        }
        if let Some(locked) = self.locked_selection_id.as_deref()
            && let Some(pos) =
                self.candidates.iter().position(|item| item.id == locked)
        {
            self.selected_index = pos;
            return;
        }
        self.selected_index = 0;
        self.locked_selection_id =
            self.candidates.first().map(|item| item.id.clone());
        self.user_navigated = false;
    }

    /// Starts a new search sequence for `query`, returning the sequence token
    /// that async results must carry to be accepted.
    pub fn begin_query(
        &mut self,
        query: &str,
        show_bind_workspace_guide: bool,
    ) -> u64 {
        let query_changed = self.active_query != query;
        query.clone_into(&mut self.active_query);
        self.show_bind_workspace_guide = show_bind_workspace_guide;
        self.query_seq = self.query_seq.wrapping_add(1);
        if query_changed && !self.user_navigated {
            self.locked_selection_id = None;
        }
        self.query_seq
    }

    /// Moves selection up (`delta = -1`) or down (`delta = 1`) with wrap-around
    /// and locks onto the selected candidate's stable `id`.
    pub fn move_selection(&mut self, delta: isize) {
        let len = self.candidates.len();
        if len == 0 {
            self.selected_index = 0;
            self.locked_selection_id = None;
            return;
        }
        let next = if delta < 0 {
            if self.selected_index == 0 {
                len - 1
            } else {
                self.selected_index - 1
            }
        } else {
            (self.selected_index + 1) % len
        };
        self.selected_index = next;
        self.user_navigated = true;
        self.locked_selection_id =
            self.candidates.get(next).map(|item| item.id.clone());
    }

    /// Explicitly focuses `index` (e.g. pointer hover) and locks its id.
    pub fn select_index(&mut self, index: usize) {
        if index < self.candidates.len() {
            self.selected_index = index;
            self.user_navigated = true;
            self.locked_selection_id = Some(self.candidates[index].id.clone());
        }
    }

    /// Applies results for `seq`, rejecting stale responses (`seq < query_seq`)
    /// and preserving the user's locked `selected_id` when it remains present.
    pub fn apply_results(
        &mut self,
        seq: u64,
        next_candidates: Vec<MentionCandidate>,
    ) -> bool {
        if seq < self.query_seq {
            return false;
        }
        self.raw_candidates = next_candidates;
        self.reproject_filtered();
        true
    }

    /// Replaces workspace-file candidates for `seq` in place while preserving
    /// non-workspace candidates and rejecting stale responses without cloning.
    pub fn apply_workspace_results(
        &mut self,
        seq: u64,
        mut workspace_files: Vec<MentionCandidate>,
    ) -> bool {
        if seq < self.query_seq {
            return false;
        }
        self.raw_candidates
            .retain(|item| item.category != MentionCategory::WorkspaceFiles);
        workspace_files.append(&mut self.raw_candidates);
        self.raw_candidates = workspace_files;
        self.reproject_filtered();
        true
    }

    /// Synchronously executes all `sources` in order and applies their combined
    /// candidates to the machine, returning the sequence token for follow-up
    /// async refinement.
    pub fn search_sources_sync(
        &mut self,
        query: &str,
        show_bind_workspace_guide: bool,
        sources: &[&dyn MentionSource],
        per_source_limit: usize,
    ) -> u64 {
        let seq = self.begin_query(query, show_bind_workspace_guide);
        let mut combined = Vec::new();
        for source in sources {
            if show_bind_workspace_guide
                && source.category() == MentionCategory::WorkspaceFiles
            {
                continue;
            }
            combined.extend(source.search(query, per_source_limit));
        }
        let _ = self.apply_results(seq, combined);
        seq
    }

    pub fn clear(&mut self) {
        self.active_query.clear();
        self.raw_candidates.clear();
        self.candidates.clear();
        self.filter_tab = MentionFilterTab::All;
        self.selected_index = 0;
        self.locked_selection_id = None;
        self.user_navigated = false;
        self.show_bind_workspace_guide = false;
    }
}

fn match_rank(needle: &str, primary: &str, secondary: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(2);
    }
    let primary_lower = primary.to_lowercase();
    if primary_lower.starts_with(needle) {
        return Some(0);
    }
    if primary_lower.contains(needle) {
        return Some(1);
    }
    let secondary_lower = secondary.to_lowercase();
    if secondary_lower.contains(needle) {
        return Some(2);
    }
    None
}

fn relative_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}
