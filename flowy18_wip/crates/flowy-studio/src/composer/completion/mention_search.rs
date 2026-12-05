//! `@` mention search engine, extensible [`MentionSource`] trait, four
//! first-party sources (`WorkspaceFiles`, `DeliverableArtifacts`,
//! `ConversationThreads`, `KnowledgeEntries`), slash catalog matching, debounce
//! sequence tracking, stale-result selection lock, and Home unbound-workspace
//! guide row support.

use std::collections::VecDeque;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use flowy_agent::{ContextReference, SkillInvocationRef};

use crate::composer::completion::trigger_machine::{
    TriggerKind, detect_trigger,
};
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
    KnowledgeEntries,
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
            Self::KnowledgeEntries => "composer.mention_group_knowledge",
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
        }
    }

    /// Returns visible tabs in display order; hides `Knowledge` when no
    /// knowledge entries are available from the host catalog.
    #[must_use]
    pub const fn visible_tabs(has_knowledge: bool) -> &'static [Self] {
        if has_knowledge {
            &[
                Self::All,
                Self::Files,
                Self::Deliverables,
                Self::Threads,
                Self::Knowledge,
            ]
        } else {
            &[Self::All, Self::Files, Self::Deliverables, Self::Threads]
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
        let (walk_root, needle) = resolve_subdir_anchor(&safe_root, query);
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((walk_root.clone(), 0));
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
                if is_dir && is_skipped_workspace_dir(name) {
                    continue;
                }
                scanned += 1;
                if is_dir && depth < MAX_WORKSPACE_WALK_DEPTH {
                    queue.push_back((path.clone(), depth + 1));
                }

                let rel = relative_display(&safe_root, &path);
                let local_rel = if walk_root == safe_root {
                    std::borrow::Cow::Borrowed(rel.as_str())
                } else {
                    std::borrow::Cow::Owned(relative_display(&walk_root, &path))
                };
                let Some(rank) = match_rank(&needle, name, &local_rel) else {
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
                        hint: None,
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

fn is_skipped_workspace_dir(name: &str) -> bool {
    SKIPPED_WORKSPACE_DIRS
        .iter()
        .any(|skipped| skipped.eq_ignore_ascii_case(name))
}

/// Resolves a safe workspace-relative directory prefix from `query` (e.g.
/// `"src/nested/ma"` -> `(<safe_root>/src/nested, "ma")`) so BFS starts inside
/// the target directory and is unaffected by the 256-entry root walk cap.
/// Fails closed on `..`, hidden/skipped directories, or symlink/reparse escapes.
fn resolve_subdir_anchor(safe_root: &Path, query: &str) -> (PathBuf, String) {
    let normalized = query.trim().replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_start_matches('/');
    let Some(last_slash) = trimmed.rfind('/') else {
        return (safe_root.to_path_buf(), trimmed.to_lowercase());
    };
    let dir_part = &trimmed[..last_slash];
    let leaf_part = &trimmed[last_slash + 1..];
    if dir_part.is_empty() {
        return (safe_root.to_path_buf(), leaf_part.to_lowercase());
    }
    let mut candidate = safe_root.to_path_buf();
    for segment in dir_part.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.starts_with('.')
            || is_skipped_workspace_dir(segment)
            || flowy_agent::has_reserved_device_component(Path::new(segment))
        {
            return (safe_root.to_path_buf(), trimmed.to_lowercase());
        }
        let mut comps = Path::new(segment).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {
                candidate.push(segment);
                let Ok(meta) = fs::symlink_metadata(&candidate) else {
                    return (safe_root.to_path_buf(), trimmed.to_lowercase());
                };
                if meta.file_type().is_symlink()
                    || crate::ports::is_link_or_unsafe_reparse(
                        &candidate, &meta,
                    )
                    || !meta.is_dir()
                {
                    return (safe_root.to_path_buf(), trimmed.to_lowercase());
                }
            }
            _ => return (safe_root.to_path_buf(), trimmed.to_lowercase()),
        }
    }
    if let Some(safe_subdir) = crate::ports::resolve_safe_local_dir(&candidate)
        && safe_subdir.starts_with(safe_root)
    {
        return (safe_subdir, leaf_part.to_lowercase());
    }
    (safe_root.to_path_buf(), trimmed.to_lowercase())
}

/// Validates whether `candidate` is a workspace directory that can safely be
/// drilled into via `Tab` under `kind` without breaking trigger parsing.
///
/// Rejects whitespace, control characters, backticks, and any directory name
/// that fails a round-trip through [`detect_trigger`] under `kind`.
#[must_use]
pub fn drillable_directory_text(
    kind: TriggerKind,
    candidate: &MentionCandidate,
) -> Option<String> {
    if !kind.is_mention_search() {
        return None;
    }
    if !matches!(
        candidate.reference,
        Some(ContextReference::WorkspaceFile { is_dir: true, .. })
    ) {
        return None;
    }
    let rel_dir = candidate
        .id
        .strip_prefix("file:")
        .unwrap_or(&candidate.title)
        .trim_end_matches('/');
    if rel_dir.is_empty()
        || rel_dir
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '`')
    {
        return None;
    }
    let drill_text = format!("{}{rel_dir}/", kind.sigil());
    detect_trigger(&drill_text, drill_text.len(), &[])
        .filter(|matched| matched.kind == kind && matched.trigger_byte == 0)
        .map(|_| drill_text)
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
                    hint: None,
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
                    hint: None,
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

/// Lightweight host-projected personal knowledge entry for `@` mention search.
/// Carries only bounded display metadata (`excerpt` <= 160 chars) so 120fps
/// composer renders never clone full knowledge bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnowledgeMentionSeed {
    pub entry_id: String,
    pub source_kind: String,
    pub name: String,
    pub usage: Option<String>,
    pub excerpt: String,
}

impl KnowledgeMentionSeed {
    pub const MAX_EXCERPT_CHARS: usize = 160;

    /// Collapses whitespace and clamps raw knowledge text to `MAX_EXCERPT_CHARS`
    /// with a trailing ellipsis so composer metadata stays compact at the port boundary.
    #[must_use]
    pub fn compact_excerpt(raw: &str) -> String {
        let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut chars = collapsed.chars();
        let mut head: String =
            chars.by_ref().take(Self::MAX_EXCERPT_CHARS).collect();
        if chars.next().is_some() {
            head.pop();
            head.push('\u{2026}');
        }
        head
    }
}

/// First-party source 4: pluggable personal knowledge entries (`@knowledge`).
#[derive(Clone, Debug, Default)]
pub struct KnowledgeMentionSource {
    entries: Arc<[KnowledgeMentionSeed]>,
}

impl KnowledgeMentionSource {
    #[must_use]
    pub const fn new(entries: Arc<[KnowledgeMentionSeed]>) -> Self {
        Self { entries }
    }
}

impl MentionSource for KnowledgeMentionSource {
    fn category(&self) -> MentionCategory {
        MentionCategory::KnowledgeEntries
    }

    fn search(&self, query: &str, limit: usize) -> Vec<MentionCandidate> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let needle = query.trim().to_lowercase();
        let mut name_counts: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        if self.entries.len() > 1 {
            for entry in self.entries.iter() {
                *name_counts
                    .entry(entry.name.trim().to_lowercase())
                    .or_insert(0) += 1;
            }
        }
        let mut scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            let usage = entry
                .usage
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let excerpt = KnowledgeMentionSeed::compact_excerpt(&entry.excerpt);
            let Some(rank) =
                match_rank(&needle, &entry.name, usage.unwrap_or_default())
                    .or_else(|| match_rank(&needle, "", &excerpt))
            else {
                continue;
            };
            let duplicate_name = self.entries.len() > 1
                && name_counts
                    .get(&entry.name.trim().to_lowercase())
                    .copied()
                    .unwrap_or(0)
                    > 1;
            let base_sub = usage
                .or_else(|| (!excerpt.is_empty()).then_some(excerpt.as_str()));
            let subtitle = match (base_sub, duplicate_name) {
                (Some(sub), true) => {
                    let short_id: String =
                        entry.entry_id.chars().take(12).collect();
                    Some(format!("{sub} · {short_id}"))
                }
                (Some(sub), false) => Some(sub.to_owned()),
                (None, true) => Some(entry.entry_id.clone()),
                (None, false) => None,
            };
            scored.push((
                rank,
                idx,
                MentionCandidate {
                    id: format!("knowledge:{}", entry.entry_id),
                    category: MentionCategory::KnowledgeEntries,
                    title: entry.name.clone(),
                    hint: None,
                    subtitle,
                    token_kind: ContextChipKind::KnowledgeEntry,
                    display_label: entry.name.clone(),
                    canonical_text: format!("@{}", entry.name),
                    reference: Some(ContextReference::KnowledgeEntry {
                        entry_id: entry.entry_id.clone(),
                        source_kind: (!entry.source_kind.trim().is_empty())
                            .then(|| entry.source_kind.clone()),
                        name: Some(entry.name.clone()),
                        usage: usage.map(str::to_owned),
                        excerpt: (!excerpt.is_empty()).then_some(excerpt),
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

/// Builds `/` completion candidates combining installed skills and optional
/// built-in composer commands (`/new`, `/clear`).
///
/// Built-in commands are emitted ONLY when `allow_commands` is true (leading `/`
/// at prompt start). Skills and commands always remain in contiguous category
/// groups (never interleaved, preventing split headers in the popover). On empty
/// query, skills precede destructive/session commands so pressing `Enter`
/// immediately never clears or replaces the active draft.
#[must_use]
pub fn search_slash_candidates(
    query: &str,
    allow_commands: bool,
    installed_skills: &[SkillChip],
    new_label: &str,
    clear_label: &str,
) -> Vec<MentionCandidate> {
    let needle = query.trim().to_lowercase();
    let mut skill_scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
    for (idx, skill) in installed_skills.iter().enumerate() {
        let rank = match_rank(&needle, &skill.title, &skill.id)
            .or_else(|| match_rank(&needle, &skill.summary, ""));
        let Some(rank) = rank else {
            continue;
        };
        let (id, meta) = skill_token_metadata(&skill.id, &skill.title);
        skill_scored.push((
            rank + 1,
            idx,
            MentionCandidate {
                id,
                category: MentionCategory::SlashSkill,
                title: meta.display_label.clone(),
                hint: skill.argument_hint.clone(),
                subtitle: (!skill.summary.trim().is_empty())
                    .then(|| skill.summary.clone()),
                token_kind: meta.kind,
                display_label: meta.display_label,
                canonical_text: meta.canonical_text,
                reference: None,
                skill: meta.skill,
                builtin_action: None,
            },
        ));
    }
    skill_scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut cmd_scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
    if allow_commands {
        let builtins = [
            ("cmd:new", "/new", new_label, BuiltinSlashAction::NewTask),
            (
                "cmd:clear",
                "/clear",
                clear_label,
                BuiltinSlashAction::ClearDraft,
            ),
        ];
        for (idx, (id, cmd, desc, action)) in builtins.into_iter().enumerate() {
            let cmd_name = cmd.trim_start_matches('/');
            if let Some(rank) = match_rank(&needle, cmd_name, desc) {
                let score = if !needle.is_empty() && cmd_name == needle {
                    0
                } else {
                    rank + 1
                };
                cmd_scored.push((
                    score,
                    idx,
                    MentionCandidate {
                        id: id.to_owned(),
                        category: MentionCategory::SlashCommand,
                        title: cmd.to_owned(),
                        hint: None,
                        subtitle: Some(desc.to_owned()),
                        token_kind: ContextChipKind::Skill,
                        display_label: cmd.to_owned(),
                        canonical_text: cmd.to_owned(),
                        reference: None,
                        skill: None,
                        builtin_action: Some(action),
                    },
                ));
            }
        }
        cmd_scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    }

    let commands_first = !needle.is_empty()
        && cmd_scored.first().is_some_and(|best_cmd| {
            skill_scored
                .first()
                .is_none_or(|best_skill| best_cmd.0 < best_skill.0)
        });

    let mut out = Vec::with_capacity(skill_scored.len() + cmd_scored.len());
    if commands_first {
        out.extend(cmd_scored.into_iter().map(|(_, _, item)| item));
        out.extend(skill_scored.into_iter().map(|(_, _, item)| item));
    } else {
        out.extend(skill_scored.into_iter().map(|(_, _, item)| item));
        out.extend(cmd_scored.into_iter().map(|(_, _, item)| item));
    }
    out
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
    pub fn cycle_filter_tab(&mut self, has_knowledge: bool) {
        let tabs = MentionFilterTab::visible_tabs(has_knowledge);
        let cur = tabs.iter().position(|t| *t == self.filter_tab).unwrap_or(0);
        let next = tabs[(cur + 1) % tabs.len()];
        self.set_filter_tab(next);
    }

    /// Ensures `Knowledge` tab resets cleanly to `All` if the knowledge catalog
    /// becomes empty while the popover is open.
    pub fn clamp_filter_tab(&mut self, has_knowledge: bool) {
        if !has_knowledge && self.filter_tab == MentionFilterTab::Knowledge {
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

#[cfg(test)]
mod tests {
    use super::*;
    fn make_temp_dir(tag: &str) -> PathBuf {
        let dir =
            crate::test_support::temp_test_path(&format!("mention-test-{tag}"));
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
            hint: None,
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

    #[test]
    fn slash_splits_leading_vs_mid_text_and_keeps_empty_query_safe() {
        let skills = vec![SkillChip {
            id: "flowy/summary".into(),
            title: "Summary".into(),
            summary: "Summarize text".into(),
            argument_hint: Some("<file>".into()),
            official: true,
        }];
        // Leading empty `/` places installed skills BEFORE `/new` and `/clear`.
        let leading_empty =
            search_slash_candidates("", true, &skills, "New", "Clear");
        assert_eq!(leading_empty.len(), 3);
        assert_eq!(leading_empty[0].category, MentionCategory::SlashSkill);
        assert_eq!(leading_empty[0].hint.as_deref(), Some("<file>"));
        assert_eq!(leading_empty[1].id, "cmd:new");
        assert_eq!(leading_empty[1].hint, None);
        assert_eq!(leading_empty[2].id, "cmd:clear");

        // Leading `/new` ranks `/new` first.
        let leading_new =
            search_slash_candidates("new", true, &skills, "New", "Clear");
        assert_eq!(leading_new.first().map(|c| c.id.as_str()), Some("cmd:new"));

        // Mid-text `/` omits built-in commands even when typing `new` or empty.
        let mid_empty =
            search_slash_candidates("", false, &skills, "New", "Clear");
        assert_eq!(mid_empty.len(), 1);
        assert_eq!(mid_empty[0].category, MentionCategory::SlashSkill);
        let mid_new =
            search_slash_candidates("new", false, &skills, "New", "Clear");
        assert_eq!(mid_new.len(), 0);

        // Non-empty `/c` with multiple skills MUST keep SlashSkill contiguous
        // (zero duplicate category headers in the popover).
        let multi_skills = vec![
            SkillChip {
                id: "flowy/code-review".into(),
                title: "Code Review".into(),
                summary: "Review code".into(),
                argument_hint: None,
                official: true,
            },
            SkillChip {
                id: "flowy/doc-check".into(),
                title: "Doc Check".into(),
                summary: "Check docs".into(),
                argument_hint: None,
                official: true,
            },
            SkillChip {
                id: "flowy/newsletter".into(),
                title: "Newsletter".into(),
                summary: "Write newsletter".into(),
                argument_hint: None,
                official: true,
            },
        ];
        let query_c =
            search_slash_candidates("c", true, &multi_skills, "New", "Clear");
        let transitions = query_c
            .windows(2)
            .filter(|w| w[0].category != w[1].category)
            .count();
        assert!(
            transitions <= 1,
            "slash categories must stay contiguous without split headers: {:?}",
            query_c
                .iter()
                .map(|c| (&c.id, c.category))
                .collect::<Vec<_>>()
        );

        // Exact `/new` outranks prefix skill `Newsletter`.
        let exact_new =
            search_slash_candidates("new", true, &multi_skills, "New", "Clear");
        assert_eq!(exact_new.first().map(|c| c.id.as_str()), Some("cmd:new"));
    }

    #[test]
    fn workspace_subdir_anchored_bfs_bypasses_256_root_cap_with_300_siblings() {
        let root = make_temp_dir("300-siblings");
        for i in 0..300 {
            fs::write(root.join(format!("a_{i:03}.txt")), "x")
                .expect("write sibling");
        }
        let target_dir = root.join("z_nested").join("deep");
        fs::create_dir_all(&target_dir).expect("create z_nested/deep");
        fs::write(target_dir.join("target_module.rs"), "fn main() {}")
            .expect("write target");
        let build_dir = root.join("target").join("debug");
        fs::create_dir_all(&build_dir).expect("create target/debug");
        fs::write(build_dir.join("artifact.bin"), "bin").expect("write bin");

        let source = WorkspaceFileMentionSource::new(Some(root.clone()));
        let direct = source.search("z_nested/deep/target", 6);
        assert!(
            direct
                .iter()
                .any(|c| c.id == "file:z_nested/deep/target_module.rs"),
            "subdir-anchored BFS must bypass 256 root cap: {direct:?}"
        );
        let listing = source.search("z_nested/", 6);
        assert!(
            listing.iter().any(|c| c.id == "file:z_nested/deep"),
            "trailing slash subdir query must list immediate children: {listing:?}"
        );

        // Path traversal, reserved Windows device names, and case-insensitive
        // SKIPPED_WORKSPACE_DIRS (`Target/`) must fail closed.
        let traversal = source.search("../target_module", 6);
        assert_eq!(traversal.len(), 0);
        let skipped_upper = source.search("Target/debug/artifact", 6);
        assert_eq!(skipped_upper.len(), 0);
        let reserved = source.search("CON/foo", 6);
        assert_eq!(reserved.len(), 0);

        // Symlink / NTFS junction directory escaping root must fail closed.
        let outside = make_temp_dir("300-siblings-outside");
        fs::write(outside.join("secret.txt"), "top-secret")
            .expect("write outside secret");
        let link_path = root.join("linked_outside");
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_path.to_string_lossy(),
                &outside.to_string_lossy(),
            ])
            .output()
            .is_ok_and(|o| o.status.success());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link_path).is_ok();
        assert!(
            linked,
            "test fixture must create symlink/NTFS junction at {link_path:?}"
        );
        let escaped = source.search("linked_outside/secret", 6);
        assert_eq!(
            escaped.len(),
            0,
            "symlink/junction subdir must fail closed: {escaped:?}"
        );

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn drillable_directory_text_rejects_spaces_backticks_and_invalid_dollar_dirs()
     {
        let mk_dir = |rel: &str| MentionCandidate {
            id: format!("file:{rel}"),
            category: MentionCategory::WorkspaceFiles,
            title: rel.to_owned(),
            hint: None,
            subtitle: None,
            token_kind: ContextChipKind::WorkspaceFile,
            display_label: rel.to_owned(),
            canonical_text: format!("@{rel}"),
            reference: Some(ContextReference::WorkspaceFile {
                path: PathBuf::from(rel),
                display_label: Some(rel.to_owned()),
                is_dir: true,
            }),
            skill: None,
            builtin_action: None,
        };
        assert_eq!(
            drillable_directory_text(TriggerKind::Mention, &mk_dir("src/ui")),
            Some("@src/ui/".to_owned())
        );
        assert_eq!(
            drillable_directory_text(
                TriggerKind::Mention,
                &mk_dir("My Reports")
            ),
            None
        );
        assert_eq!(
            drillable_directory_text(
                TriggerKind::Mention,
                &mk_dir("2026 季度报告")
            ),
            None
        );
        assert_eq!(
            drillable_directory_text(TriggerKind::Mention, &mk_dir("a`b")),
            None
        );
        assert_eq!(
            drillable_directory_text(TriggerKind::DollarAlias, &mk_dir("2026")),
            None
        );
        assert_eq!(
            drillable_directory_text(TriggerKind::DollarAlias, &mk_dir("docs")),
            Some("$docs/".to_owned())
        );
    }

    #[test]
    fn knowledge_source_disambiguates_duplicates_and_filter_tabs_preserve_raw()
    {
        let seeds: Arc<[KnowledgeMentionSeed]> = Arc::from([
            KnowledgeMentionSeed {
                entry_id: "kb-1".into(),
                source_kind: "wiki".into(),
                name: "Architecture".into(),
                usage: Some("Backend".into()),
                excerpt: "Axum backend notes".into(),
            },
            KnowledgeMentionSeed {
                entry_id: "kb-2".into(),
                source_kind: "wiki".into(),
                name: "Architecture".into(),
                usage: Some("Frontend".into()),
                excerpt: "GPUI frontend notes".into(),
            },
        ]);
        let kb = KnowledgeMentionSource::new(seeds);
        let deliverables = DeliverableArtifactMentionSource::new(vec![
            DeliverableMentionSeed {
                artifact_id: "art-1".into(),
                display_name: "Architecture.pdf".into(),
                subtitle: None,
            },
        ]);

        assert_eq!(
            MentionFilterTab::visible_tabs(false),
            &[
                MentionFilterTab::All,
                MentionFilterTab::Files,
                MentionFilterTab::Deliverables,
                MentionFilterTab::Threads,
            ]
        );
        assert_eq!(
            MentionFilterTab::visible_tabs(true).last(),
            Some(&MentionFilterTab::Knowledge)
        );

        let mut machine = MentionSearchMachine::new();
        machine.search_sources_sync("arch", false, &[&deliverables, &kb], 6);
        assert_eq!(machine.candidates().len(), 3);

        machine.set_filter_tab(MentionFilterTab::Knowledge);
        assert_eq!(machine.candidates().len(), 2);
        assert_ne!(machine.candidates()[0].id, machine.candidates()[1].id);
        assert_ne!(
            machine.candidates()[0].subtitle,
            machine.candidates()[1].subtitle
        );

        // Cycling back to All restores deliverables from raw_candidates without re-querying.
        machine.cycle_filter_tab(true);
        assert_eq!(machine.filter_tab(), MentionFilterTab::All);
        assert_eq!(machine.candidates().len(), 3);
    }
}
