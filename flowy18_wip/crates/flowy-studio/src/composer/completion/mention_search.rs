//! `@` mention search engine, extensible [`MentionSource`] trait, three
//! first-party sources (`WorkspaceFiles`, `DeliverableArtifacts`,
//! `ConversationThreads`), slash catalog matching, debounce sequence tracking,
//! stale-result selection lock, and Home unbound-workspace guide row support.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};

use flowy_agent::{ContextReference, SkillInvocationRef};

use crate::composer::input::inline_tokens::{
    ComposerTokenMetadata, skill_token_metadata,
};
use crate::context_chips::ContextChipKind;
use crate::ports::SkillChip;

/// Debounce window (milliseconds) for asynchronous workspace mention queries.
pub const MENTION_SEARCH_DEBOUNCE_MS: u64 = 90;
const MAX_WORKSPACE_WALK_ENTRIES: usize = 256;
const MAX_WORKSPACE_WALK_DEPTH: usize = 4;
const SKIPPED_WORKSPACE_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".next",
    "dist",
    "build",
    "__pycache__",
];

/// Grouping category displayed in the `@` mention popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MentionCategory {
    WorkspaceFiles,
    DeliverableArtifacts,
    ConversationThreads,
    /// Reserved extension point for Slice 3/4 connector & MCP resources.
    #[allow(dead_code)]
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
            Self::ConnectorResources => "composer.add_connectors_heading",
            Self::SlashSkill => "composer.add_skills_heading",
            Self::SlashCommand => "composer.slash_group_commands",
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

/// First-party source 1: files and folders under the active bound workspace.
#[derive(Clone, Debug)]
pub struct WorkspaceFileMentionSource {
    root: Option<PathBuf>,
}

impl WorkspaceFileMentionSource {
    #[must_use]
    pub const fn new(root: Option<PathBuf>) -> Self {
        Self { root }
    }
}

impl MentionSource for WorkspaceFileMentionSource {
    fn category(&self) -> MentionCategory {
        MentionCategory::WorkspaceFiles
    }

    fn search(&self, query: &str, limit: usize) -> Vec<MentionCandidate> {
        let Some(root) = self.root.as_deref() else {
            return Vec::new();
        };
        let Some(safe_root) = crate::ports::resolve_safe_local_dir(root) else {
            return Vec::new();
        };
        let needle = query.trim().to_lowercase();
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((safe_root.clone(), 0));
        let mut scanned = 0_usize;
        let mut scored: Vec<(u8, String, MentionCandidate)> = Vec::new();

        while let Some((dir, depth)) = queue.pop_front() {
            if scanned >= MAX_WORKSPACE_WALK_ENTRIES {
                break;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect();
            children.sort();

            for path in children {
                if scanned >= MAX_WORKSPACE_WALK_ENTRIES {
                    break;
                }
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_type().is_symlink()
                    || crate::ports::is_link_or_unsafe_reparse(&path, &meta)
                {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|n| n.to_str())
                else {
                    continue;
                };
                if name.starts_with('.') && name != ".env.example" {
                    continue;
                }
                let is_dir = meta.is_dir();
                if is_dir && SKIPPED_WORKSPACE_DIRS.contains(&name) {
                    continue;
                }
                scanned += 1;
                if is_dir && depth < MAX_WORKSPACE_WALK_DEPTH {
                    queue.push_back((path.clone(), depth + 1));
                }

                let rel = relative_display(&safe_root, &path);
                let Some(rank) = match_rank(&needle, name, &rel) else {
                    continue;
                };
                let display_label = name.to_owned();
                let canonical_text = format!("@{rel}");
                let id = format!("file:{rel}");
                let subtitle = (rel != name).then_some(rel.clone());
                scored.push((
                    rank,
                    rel,
                    MentionCandidate {
                        id,
                        category: MentionCategory::WorkspaceFiles,
                        title: display_label.clone(),
                        subtitle,
                        token_kind: ContextChipKind::WorkspaceFile,
                        display_label: display_label.clone(),
                        canonical_text,
                        reference: Some(ContextReference::WorkspaceFile {
                            path,
                            display_label: Some(display_label),
                            is_dir,
                        }),
                        skill: None,
                        builtin_action: None,
                    },
                ));
            }
        }

        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, item)| item)
            .collect()
    }
}

/// Lightweight UI-projected deliverable entry for `@` mention search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliverableMentionSeed {
    pub artifact_id: String,
    pub display_name: String,
    pub subtitle: Option<String>,
}

/// First-party source 2: Deliverables from the library projection.
#[derive(Clone, Debug, Default)]
pub struct DeliverableArtifactMentionSource {
    items: Vec<DeliverableMentionSeed>,
}

impl DeliverableArtifactMentionSource {
    #[must_use]
    pub const fn new(items: Vec<DeliverableMentionSeed>) -> Self {
        Self { items }
    }
}

impl MentionSource for DeliverableArtifactMentionSource {
    fn category(&self) -> MentionCategory {
        MentionCategory::DeliverableArtifacts
    }

    fn search(&self, query: &str, limit: usize) -> Vec<MentionCandidate> {
        let needle = query.trim().to_lowercase();
        let mut scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
        for (idx, item) in self.items.iter().enumerate() {
            let sub = item.subtitle.as_deref().unwrap_or_default();
            let Some(rank) = match_rank(&needle, &item.display_name, sub)
            else {
                continue;
            };
            let id = format!("artifact:{}", item.artifact_id);
            scored.push((
                rank,
                idx,
                MentionCandidate {
                    id,
                    category: MentionCategory::DeliverableArtifacts,
                    title: item.display_name.clone(),
                    subtitle: item.subtitle.clone(),
                    token_kind: ContextChipKind::DeliverableArtifact,
                    display_label: item.display_name.clone(),
                    canonical_text: format!("@{}", item.display_name),
                    reference: Some(ContextReference::DeliverableArtifact {
                        artifact_id: item.artifact_id.clone(),
                        display_name: Some(item.display_name.clone()),
                    }),
                    skill: None,
                    builtin_action: None,
                },
            ));
        }
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, item)| item)
            .collect()
    }
}

/// Lightweight UI-projected conversation entry for `@` mention search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadMentionSeed {
    pub session_id: String,
    pub title: String,
    pub subtitle: Option<String>,
}

/// First-party source 3: historical conversation threads.
#[derive(Clone, Debug, Default)]
pub struct ConversationThreadMentionSource {
    threads: Vec<ThreadMentionSeed>,
}

impl ConversationThreadMentionSource {
    #[must_use]
    pub const fn new(threads: Vec<ThreadMentionSeed>) -> Self {
        Self { threads }
    }
}

impl MentionSource for ConversationThreadMentionSource {
    fn category(&self) -> MentionCategory {
        MentionCategory::ConversationThreads
    }

    fn search(&self, query: &str, limit: usize) -> Vec<MentionCandidate> {
        let needle = query.trim().to_lowercase();
        let mut scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
        for (idx, thread) in self.threads.iter().enumerate() {
            let sub = thread.subtitle.as_deref().unwrap_or_default();
            let Some(rank) = match_rank(&needle, &thread.title, sub) else {
                continue;
            };
            let id = format!("thread:{}", thread.session_id);
            scored.push((
                rank,
                idx,
                MentionCandidate {
                    id,
                    category: MentionCategory::ConversationThreads,
                    title: thread.title.clone(),
                    subtitle: thread.subtitle.clone(),
                    token_kind: ContextChipKind::ConversationThread,
                    display_label: thread.title.clone(),
                    canonical_text: format!("@{}", thread.title),
                    reference: Some(ContextReference::ConversationThread {
                        session_id: thread.session_id.clone(),
                        title: Some(thread.title.clone()),
                    }),
                    skill: None,
                    builtin_action: None,
                },
            ));
        }
        scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, item)| item)
            .collect()
    }
}

/// Builds `/` completion candidates combining installed skills and built-in
/// composer commands (`/new`, `/clear`).
#[must_use]
pub fn search_slash_candidates(
    query: &str,
    installed_skills: &[SkillChip],
    new_label: &str,
    clear_label: &str,
) -> Vec<MentionCandidate> {
    let needle = query.trim().to_lowercase();
    let mut results = Vec::new();
    for skill in installed_skills {
        if match_rank(&needle, &skill.title, &skill.id).is_none()
            && match_rank(&needle, &skill.summary, "").is_none()
        {
            continue;
        }
        let (id, meta) = skill_token_metadata(&skill.id, &skill.title);
        results.push(MentionCandidate {
            id,
            category: MentionCategory::SlashSkill,
            title: meta.display_label.clone(),
            subtitle: (!skill.summary.trim().is_empty())
                .then(|| skill.summary.clone()),
            token_kind: meta.kind,
            display_label: meta.display_label,
            canonical_text: meta.canonical_text,
            reference: None,
            skill: meta.skill,
            builtin_action: None,
        });
    }

    let builtins = [
        ("cmd:new", "/new", new_label, BuiltinSlashAction::NewTask),
        (
            "cmd:clear",
            "/clear",
            clear_label,
            BuiltinSlashAction::ClearDraft,
        ),
    ];
    for (id, cmd, desc, action) in builtins {
        if match_rank(&needle, cmd.trim_start_matches('/'), desc).is_some() {
            results.push(MentionCandidate {
                id: id.to_owned(),
                category: MentionCategory::SlashCommand,
                title: cmd.to_owned(),
                subtitle: Some(desc.to_owned()),
                token_kind: ContextChipKind::Skill,
                display_label: cmd.to_owned(),
                canonical_text: cmd.to_owned(),
                reference: None,
                skill: None,
                builtin_action: Some(action),
            });
        }
    }
    results
}

/// Pure-Rust mention search coordinator with sequence ordering, Home
/// unbound-workspace guide state, and stale-result selection lock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MentionSearchMachine {
    query_seq: u64,
    active_query: String,
    candidates: Vec<MentionCandidate>,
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
        self.candidates = next_candidates;
        if self.candidates.is_empty() {
            self.selected_index = 0;
            self.locked_selection_id = None;
            return true;
        }
        if let Some(locked) = self.locked_selection_id.as_deref()
            && let Some(pos) =
                self.candidates.iter().position(|item| item.id == locked)
        {
            self.selected_index = pos;
            return true;
        }
        self.selected_index = 0;
        self.locked_selection_id =
            self.candidates.first().map(|item| item.id.clone());
        self.user_navigated = false;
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
        self.candidates.clear();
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "flowy-mention-test-{tag}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp workspace");
        dir
    }

    #[test]
    fn searches_all_three_sources_and_keeps_deliverables_and_threads_on_unbound_home()
     {
        let root = make_temp_dir("three-sources");
        fs::create_dir_all(root.join("docs")).expect("create docs dir");
        fs::write(root.join("docs/report.md"), "# Q3").expect("write report");
        fs::write(root.join("README.md"), "hello").expect("write readme");

        let files = WorkspaceFileMentionSource::new(Some(root.clone()));
        let deliverables = DeliverableArtifactMentionSource::new(vec![
            DeliverableMentionSeed {
                artifact_id: "art-1".into(),
                display_name: "Quarterly Report.pdf".into(),
                subtitle: Some("Q3 finance".into()),
            },
        ]);
        let threads =
            ConversationThreadMentionSource::new(vec![ThreadMentionSeed {
                session_id: "sess-1".into(),
                title: "Report review thread".into(),
                subtitle: None,
            }]);

        let mut machine = MentionSearchMachine::new();
        machine.search_sources_sync(
            "report",
            false,
            &[&files, &deliverables, &threads],
            8,
        );
        assert!(!machine.show_bind_workspace_guide());
        let categories: Vec<MentionCategory> =
            machine.candidates().iter().map(|c| c.category).collect();
        assert!(categories.contains(&MentionCategory::WorkspaceFiles));
        assert!(categories.contains(&MentionCategory::DeliverableArtifacts));
        assert!(categories.contains(&MentionCategory::ConversationThreads));

        // Home unbound workspace: guide row enabled, deliverables + threads
        // remain searchable.
        let unbound_files = WorkspaceFileMentionSource::new(None);
        machine.search_sources_sync(
            "report",
            true,
            &[&unbound_files, &deliverables, &threads],
            8,
        );
        assert!(machine.show_bind_workspace_guide());
        let unbound_cats: Vec<MentionCategory> =
            machine.candidates().iter().map(|c| c.category).collect();
        assert!(!unbound_cats.contains(&MentionCategory::WorkspaceFiles));
        assert!(unbound_cats.contains(&MentionCategory::DeliverableArtifacts));
        assert!(unbound_cats.contains(&MentionCategory::ConversationThreads));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_result_rejection_and_selection_lock_prevent_cursor_jump() {
        let mk = |id: &str| MentionCandidate {
            id: id.to_owned(),
            category: MentionCategory::DeliverableArtifacts,
            title: id.to_owned(),
            subtitle: None,
            token_kind: ContextChipKind::DeliverableArtifact,
            display_label: id.to_owned(),
            canonical_text: format!("@{id}"),
            reference: None,
            skill: None,
            builtin_action: None,
        };

        let mut machine = MentionSearchMachine::new();
        let seq1 = machine.begin_query("r", false);
        assert!(machine.apply_results(seq1, vec![mk("a"), mk("b"), mk("c")]));
        // User arrows down to "b".
        machine.move_selection(1);
        assert_eq!(
            machine.selected_candidate().map(|c| c.id.as_str()),
            Some("b")
        );

        // Async refresh prepends "z" and moves "b" to index 2 -> selection
        // must stay locked on "b" instead of jumping back to index 0!
        let seq2 = machine.begin_query("re", false);
        assert!(
            machine
                .apply_results(seq2, vec![mk("z"), mk("a"), mk("b"), mk("c")])
        );
        assert_eq!(machine.selected_index(), 2);
        assert_eq!(
            machine.selected_candidate().map(|c| c.id.as_str()),
            Some("b")
        );

        // Out-of-order stale response from seq1 must be ignored completely.
        assert!(!machine.apply_results(seq1, vec![mk("stale")]));
        assert_eq!(
            machine.selected_candidate().map(|c| c.id.as_str()),
            Some("b")
        );
    }
}
