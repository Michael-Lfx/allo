//! Pure Quick Search matching, scoring, highlight span computation, and result
//! row assembly across host-owned in-memory projections (< 1ms).
//!
//! Searches sessions (titles, bound workspace folder names/paths, and message
//! snippets), library deliverables, installed skills, and empty-query quick
//! jumps without touching GPUI view state.

use flowy_agent::{AgentHandle, InstalledSkill, SessionSearchHit};
use flowy_library::LibraryItem;

use crate::i18n::I18n;

const MAX_SESSION_HITS: usize = 6;
const MAX_LIBRARY_HITS: usize = 5;
const MAX_SKILL_HITS: usize = 4;
const MAX_SCOPED_HITS: usize = 15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum SearchScope {
    #[default]
    All,
    Sessions,
    Library,
    Skills,
}

impl SearchScope {
    pub(in crate::app) const ALL: [Self; 4] =
        [Self::All, Self::Sessions, Self::Library, Self::Skills];

    pub(in crate::app) const fn label_key(self) -> &'static str {
        match self {
            Self::All => "search.scope_all",
            Self::Sessions => "search.group_sessions",
            Self::Library => "search.group_library",
            Self::Skills => "search.group_skills",
        }
    }

    pub(in crate::app) const fn step(self, delta: isize) -> Self {
        let len = Self::ALL.len().cast_signed();
        let idx = match self {
            Self::All => 0,
            Self::Sessions => 1,
            Self::Library => 2,
            Self::Skills => 3,
        };
        let next = (idx + delta).rem_euclid(len).cast_unsigned();
        Self::ALL[next]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum SearchTarget {
    Session(String),
    Artifact(String),
    Skill,
    NavigateBoard,
    NavigateLibrary,
    NewTask,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct QuickSearchRow {
    pub(in crate::app) section_key: &'static str,
    pub(in crate::app) title: String,
    pub(in crate::app) subtitle: Option<String>,
    pub(in crate::app) badge: Option<String>,
    pub(in crate::app) target: SearchTarget,
    pub(in crate::app) score: u32,
}

/// Read-only in-memory projections queried by [`build_search_results`].
pub(in crate::app) struct QuickSearchSources<'a> {
    pub(in crate::app) agent: &'a AgentHandle,
    pub(in crate::app) library_items: &'a [LibraryItem],
    pub(in crate::app) installed_skills: &'a [InstalledSkill],
    pub(in crate::app) i18n: &'a I18n,
}

/// Splits and deduplicates a search query into lowercase character tokens once
/// per render frame so match highlighting avoids redundant per-row work.
pub(super) fn tokenize_query(query: &str) -> Vec<Vec<char>> {
    let mut tokens: Vec<Vec<char>> = query
        .split_whitespace()
        .map(|tok| tok.chars().flat_map(char::to_lowercase).collect())
        .filter(|tok: &Vec<char>| !tok.is_empty())
        .collect();
    tokens.sort_unstable();
    tokens.dedup();
    tokens
}

/// Finds sorted, merged UTF-8 byte ranges in `text` matching any pre-tokenized
/// lowercase query token. Every returned range is guaranteed to sit on valid
/// UTF-8 char boundaries of `text`, even when `char::to_lowercase` expands one
/// character into multiple scalars (e.g. `İ`).
pub(super) fn highlight_byte_ranges_tokens(
    text: &str,
    tokens: &[Vec<char>],
) -> Vec<std::ops::Range<usize>> {
    if text.is_empty() || tokens.is_empty() {
        return Vec::new();
    }

    let mut lower_chars = Vec::with_capacity(text.len());
    let mut lower_spans: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (start, ch) in text.char_indices() {
        let end = start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            lower_chars.push(lower);
            lower_spans.push((start, end));
        }
    }

    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for tok in tokens {
        let tlen = tok.len();
        if tlen > lower_chars.len() {
            continue;
        }
        let mut i = 0;
        while i + tlen <= lower_chars.len() {
            if lower_chars[i..i + tlen] == tok[..] {
                let byte_start = lower_spans[i].0;
                let byte_end = lower_spans[i + tlen - 1].1;
                ranges.push(byte_start..byte_end);
                i += tlen;
            } else {
                i += 1;
            }
        }
    }
    if ranges.is_empty() {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<std::ops::Range<usize>> =
        Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

/// Pure multi-token scorer used for library items, projects, and skills.
#[must_use]
pub(in crate::app) fn score_fields(query: &str, fields: &[&str]) -> u32 {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return 0;
    }
    let full = tokens.join(" ");
    let mut best = 0_u32;
    for (idx, field) in fields.iter().enumerate() {
        let trimmed = field.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        let weight = if idx == 0 { 100 } else { 70 };
        if lower == full {
            best = best.max(weight + 25);
        } else if lower.starts_with(&full) {
            best = best.max(weight + 10);
        } else if tokens.iter().all(|tok| lower.contains(tok.as_str())) {
            best = best.max(weight);
        }
    }
    if best > 0 {
        return best;
    }
    // Cross-field match (all tokens appear somewhere across the fields).
    let combined = fields.join(" ").to_lowercase();
    if tokens.iter().all(|tok| combined.contains(tok.as_str())) {
        return 45;
    }
    0
}

/// Counts preceding section headers so `ScrollHandle::scroll_to_item` targets
/// the actual child index inside `quick-search-list`.
pub(super) fn scroll_child_index_for_row(
    rows: &[QuickSearchRow],
    target_idx: usize,
) -> usize {
    if target_idx == 0 {
        return 0;
    }
    let mut child_idx = 0_usize;
    let mut last_section: Option<&'static str> = None;
    for (idx, row) in rows.iter().enumerate() {
        if last_section != Some(row.section_key) {
            last_section = Some(row.section_key);
            child_idx += 1;
        }
        if idx == target_idx {
            break;
        }
        child_idx += 1;
    }
    child_idx
}

/// Builds grouped, scored Quick Search rows from in-memory host projections.
pub(in crate::app) fn build_search_results(
    raw_query: &str,
    scope: SearchScope,
    sources: &QuickSearchSources<'_>,
) -> Vec<QuickSearchRow> {
    let query = raw_query.trim();
    let i18n = sources.i18n;
    let mut rows = Vec::new();

    if query.is_empty() {
        match scope {
            SearchScope::All => {
                for hit in sources.agent.search_sessions("", 5) {
                    rows.push(session_hit_row(
                        hit,
                        "search.group_recent",
                        false,
                        i18n,
                    ));
                }
                rows.push(QuickSearchRow {
                    section_key: "search.group_actions",
                    title: i18n.t("dock.new_task"),
                    subtitle: None,
                    badge: None,
                    target: SearchTarget::NewTask,
                    score: 10,
                });
                rows.push(QuickSearchRow {
                    section_key: "search.group_actions",
                    title: i18n.t("dock.board"),
                    subtitle: None,
                    badge: None,
                    target: SearchTarget::NavigateBoard,
                    score: 9,
                });
                rows.push(QuickSearchRow {
                    section_key: "search.group_actions",
                    title: i18n.t("dock.library"),
                    subtitle: None,
                    badge: None,
                    target: SearchTarget::NavigateLibrary,
                    score: 8,
                });
            }
            SearchScope::Sessions => {
                for hit in sources.agent.search_sessions("", 10) {
                    rows.push(session_hit_row(
                        hit,
                        "search.group_sessions",
                        true,
                        i18n,
                    ));
                }
            }
            SearchScope::Library => {
                let mut items: Vec<_> = sources.library_items.iter().collect();
                items.sort_by_key(|a| std::cmp::Reverse(a.delivered_at_ms));
                for item in items.into_iter().take(10) {
                    rows.push(library_hit_row(item, 10));
                }
            }
            SearchScope::Skills => {
                for skill in sources.installed_skills.iter().take(10) {
                    rows.push(skill_hit_row(skill, 10));
                }
            }
        }
        return rows;
    }

    // 1. Sessions (titles + bound folder names + message snippets, redacted)
    if matches!(scope, SearchScope::All | SearchScope::Sessions) {
        let cap = if scope == SearchScope::Sessions {
            MAX_SCOPED_HITS
        } else {
            MAX_SESSION_HITS
        };
        for hit in sources.agent.search_sessions(query, cap) {
            rows.push(session_hit_row(
                hit,
                "search.group_sessions",
                true,
                i18n,
            ));
        }
    }

    // 2. Library deliverables
    if matches!(scope, SearchScope::All | SearchScope::Library) {
        let cap = if scope == SearchScope::Library {
            MAX_SCOPED_HITS
        } else {
            MAX_LIBRARY_HITS
        };
        let mut lib_hits: Vec<QuickSearchRow> = sources
            .library_items
            .iter()
            .filter_map(|item| {
                let score = score_fields(
                    query,
                    &[
                        item.title.as_str(),
                        item.original_name.as_str(),
                        item.source_title.as_str(),
                        item.extension.as_str(),
                    ],
                );
                (score > 0).then(|| library_hit_row(item, score))
            })
            .collect();
        lib_hits.sort_by_key(|a| std::cmp::Reverse(a.score));
        lib_hits.truncate(cap);
        rows.extend(lib_hits);
    }

    // 3. Installed skills
    if matches!(scope, SearchScope::All | SearchScope::Skills) {
        let cap = if scope == SearchScope::Skills {
            MAX_SCOPED_HITS
        } else {
            MAX_SKILL_HITS
        };
        let mut skill_hits: Vec<QuickSearchRow> = sources
            .installed_skills
            .iter()
            .filter_map(|skill| {
                let id_str =
                    format!("{}/{}", skill.id.owner_handle, skill.id.slug);
                let title = if skill.name.trim().is_empty() {
                    skill.id.slug.as_str()
                } else {
                    skill.name.as_str()
                };
                let score = score_fields(
                    query,
                    &[title, &id_str, skill.description.as_str()],
                );
                (score > 0).then(|| skill_hit_row(skill, score))
            })
            .collect();
        skill_hits.sort_by_key(|a| std::cmp::Reverse(a.score));
        skill_hits.truncate(cap);
        rows.extend(skill_hits);
    }

    rows
}

fn library_hit_row(item: &LibraryItem, score: u32) -> QuickSearchRow {
    let ext = item.extension.trim_start_matches('.');
    QuickSearchRow {
        section_key: "search.group_library",
        title: item.title.clone(),
        subtitle: (!item.source_title.is_empty())
            .then(|| item.source_title.clone()),
        badge: (!ext.is_empty()).then(|| ext.to_ascii_uppercase()),
        target: SearchTarget::Artifact(item.id.clone()),
        score,
    }
}

fn skill_hit_row(skill: &InstalledSkill, score: u32) -> QuickSearchRow {
    let id_str = format!("{}/{}", skill.id.owner_handle, skill.id.slug);
    let title = if skill.name.trim().is_empty() {
        skill.id.slug.clone()
    } else {
        skill.name.clone()
    };
    QuickSearchRow {
        section_key: "search.group_skills",
        title,
        subtitle: (!skill.description.trim().is_empty())
            .then(|| skill.description.trim().to_owned()),
        badge: Some(format!("/skill:{id_str}")),
        target: SearchTarget::Skill,
        score,
    }
}

fn session_hit_row(
    hit: SessionSearchHit,
    section_key: &'static str,
    include_archived_badge: bool,
    i18n: &I18n,
) -> QuickSearchRow {
    let title = if hit.title.trim().is_empty() {
        i18n.t("dock.new_task")
    } else {
        flowy_studio::ports::redact_trace_text(&hit.title)
    };
    let workspace_name = hit
        .workspace_root
        .as_deref()
        .map(flowy_studio::workspaces::folder_basename);
    let subtitle = hit
        .snippet
        .as_deref()
        .map(flowy_studio::ports::redact_trace_text)
        .or_else(|| {
            hit.workspace_root.as_deref().map(|root| {
                let compact =
                    flowy_studio::workspaces::compact_workspace_path(root);
                flowy_studio::ports::redact_trace_text(&compact)
            })
        });
    let badge = if include_archived_badge && hit.archived {
        Some(i18n.t("chat.archived_badge"))
    } else if hit.pinned {
        Some(i18n.t("chat.pinned_badge"))
    } else {
        workspace_name
    };
    QuickSearchRow {
        section_key,
        title,
        subtitle,
        badge,
        target: SearchTarget::Session(hit.session_id),
        score: hit.score,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        QuickSearchRow, SearchScope, SearchTarget,
        highlight_byte_ranges_tokens, score_fields, scroll_child_index_for_row,
        tokenize_query,
    };

    fn highlight_byte_ranges(
        text: &str,
        query: &str,
    ) -> Vec<std::ops::Range<usize>> {
        let tokens = tokenize_query(query);
        highlight_byte_ranges_tokens(text, &tokens)
    }

    #[test]
    fn score_fields_prefers_exact_and_prefix_over_cross_field() {
        let exact = score_fields("周报", &["周报", "摘要"]);
        let prefix = score_fields("周报", &["周报汇总", "摘要"]);
        let body = score_fields("周报", &["日常任务", "本周周报汇总"]);
        let cross = score_fields("销售 deck", &["Q3 销售", "report_deck.pptx"]);
        assert!(exact > prefix);
        assert!(prefix > body);
        assert!(body > cross);
        assert!(cross > 0);
        assert_eq!(score_fields("不存在", &["周报", "摘要"]), 0);
    }

    #[test]
    fn highlight_byte_ranges_handles_cjk_unicode_case_expansion_and_overlaps() {
        // CJK + ASCII mixed case
        let text = "Q3 销售周报 Revenue_Deck.pptx";
        let ranges = highlight_byte_ranges(text, "周报 deck");
        let matched: Vec<&str> =
            ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(matched, vec!["周报", "Deck"]);

        // Overlapping tokens merge into one contiguous range.
        let overlap = "abcdef";
        let merged = highlight_byte_ranges(overlap, "abc bcd");
        assert_eq!(merged, vec![0..4]);

        // Unicode case-expansion (`İ` U+0130 -> `i` + combining dot) & emoji
        // must always produce valid UTF-8 char boundaries without panicking.
        let turkish = "🚀 İstanbul report";
        let tr_ranges = highlight_byte_ranges(turkish, "report");
        assert_eq!(tr_ranges.len(), 1);
        assert_eq!(&turkish[tr_ranges[0].clone()], "report");
        for r in highlight_byte_ranges(turkish, "i") {
            assert!(turkish.is_char_boundary(r.start));
            assert!(turkish.is_char_boundary(r.end));
        }

        assert_eq!(
            highlight_byte_ranges("", "abc"),
            Vec::<std::ops::Range<usize>>::new()
        );
        assert_eq!(
            highlight_byte_ranges("abc", "   "),
            Vec::<std::ops::Range<usize>>::new()
        );
    }

    #[test]
    fn search_scope_step_wraps_forward_and_backward() {
        assert_eq!(SearchScope::All.step(1), SearchScope::Sessions);
        assert_eq!(SearchScope::Skills.step(1), SearchScope::All);
        assert_eq!(SearchScope::All.step(-1), SearchScope::Skills);
        assert_eq!(SearchScope::Library.step(-1), SearchScope::Sessions);
    }

    #[test]
    fn scroll_child_index_counts_preceding_section_headers() {
        let row = |section_key: &'static str, title: &str| QuickSearchRow {
            section_key,
            title: title.to_owned(),
            subtitle: None,
            badge: None,
            target: SearchTarget::NewTask,
            score: 10,
        };
        let rows = vec![
            row("search.group_recent", "A"),
            row("search.group_recent", "B"),
            row("search.group_actions", "C"),
        ];
        assert_eq!(scroll_child_index_for_row(&rows, 0), 0);
        assert_eq!(scroll_child_index_for_row(&rows, 1), 2);
        assert_eq!(scroll_child_index_for_row(&rows, 2), 4);
    }
}
