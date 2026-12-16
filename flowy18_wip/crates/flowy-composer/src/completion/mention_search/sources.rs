//! First-party `@` mention search sources: workspace files/folders,
//! deliverable artifacts, historical conversation threads, and personal
//! knowledge entries.

use flowy_core::fs;
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use flowy_agent::ContextReference;

use crate::completion::trigger_machine::{TriggerKind, detect_trigger};
use crate::context_chips::ContextChipKind;

use super::{
    MentionCandidate, MentionCategory, MentionSource, match_rank,
    relative_display,
};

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
        let Some(safe_root) = flowy_studio_ports::resolve_safe_local_dir(root)
        else {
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
                    || flowy_studio_ports::is_link_or_unsafe_reparse(
                        &path, &meta,
                    )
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

/// Resolves a safe workspace-relative directory prefix from `query`.
///
/// For example, `"src/nested/ma"` resolves to `(<safe_root>/src/nested, "ma")`
/// so BFS starts inside the target directory and is unaffected by the 256-entry
/// root walk cap. Fails closed on `..`, hidden/skipped directories, or
/// symlink/reparse escapes.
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
                    || flowy_studio_ports::is_link_or_unsafe_reparse(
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
    if let Some(safe_subdir) =
        flowy_studio_ports::resolve_safe_local_dir(&candidate)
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
///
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
    /// with a trailing ellipsis so composer metadata stays compact at the port
    /// boundary.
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
            if entry.entry_id.trim().is_empty() {
                continue;
            }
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

/// One indexed opus the host projected for `@` search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpusMentionSeed {
    pub opus_id: String,
    pub title: String,
    pub logline: String,
}

/// First-party source for works in the creation catalog.
#[derive(Clone, Debug, Default)]
pub struct OpusMentionSource {
    entries: Arc<[OpusMentionSeed]>,
}

impl OpusMentionSource {
    #[must_use]
    pub const fn new(entries: Arc<[OpusMentionSeed]>) -> Self {
        Self { entries }
    }
}

impl MentionSource for OpusMentionSource {
    fn category(&self) -> MentionCategory {
        MentionCategory::Opus
    }

    fn search(&self, query: &str, limit: usize) -> Vec<MentionCandidate> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let needle = query.trim().to_lowercase();
        let mut scored: Vec<(u8, usize, MentionCandidate)> = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            let Some(rank) = match_rank(&needle, &entry.title, &entry.logline)
            else {
                continue;
            };
            let subtitle = (!entry.logline.trim().is_empty())
                .then(|| entry.logline.clone());
            scored.push((
                rank,
                idx,
                MentionCandidate {
                    id: format!("opus:{}", entry.opus_id),
                    category: MentionCategory::Opus,
                    title: entry.title.clone(),
                    hint: None,
                    subtitle,
                    token_kind: ContextChipKind::Opus,
                    display_label: entry.title.clone(),
                    canonical_text: format!("@{}", entry.title),
                    reference: Some(ContextReference::Opus {
                        opus_id: entry.opus_id.clone(),
                        title: Some(entry.title.clone()),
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
