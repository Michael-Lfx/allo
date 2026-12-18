//! Pure Quick Search matching, scoring, highlight span computation, and result
//! row assembly across host-owned in-memory projections (< 1ms).
//!
//! Searches precise works and message anchors via
//! [`AgentHandle::search_precise`], legacy top-level sessions (for multi-root
//! fixtures), library deliverables (by redacted title, filename, source title,
//! extension, category, and media type), installed skills, and empty-query
//! quick jumps without touching GPUI view state.

use std::cmp::Reverse;
use std::collections::HashSet;

use flowy_agent::{
    AgentHandle, ChatHistoryAnchor, ChildWorkState, InstalledSkill,
    PreciseSearchResults, SessionSearchHit,
};
use flowy_library::LibraryItem;

use super::row_projection::{
    SECTION_LIBRARY, SECTION_MESSAGES, SECTION_SESSIONS, SECTION_SKILLS,
    SECTION_WORKS, build_library_rows, build_message_rows, build_skill_rows,
    build_work_rows, is_hidden_internal_text, localized_work_state_labels,
    quick_action_row, render_library_rows, session_hit_row, skill_hit_row,
};
use crate::i18n::I18n;

const MAX_RECENT_WORKS: usize = 5;
const MAX_EMPTY_SCOPED_HITS: usize = 10;
const MAX_WORK_HITS: usize = 6;
const MAX_MESSAGE_HITS: usize = 6;
const MAX_LIBRARY_HITS: usize = 5;
const MAX_SKILL_HITS: usize = 4;
const MAX_SESSION_HITS: usize = 6;
const MAX_SCOPED_HITS: usize = 15;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum SearchScope {
    #[default]
    All,
    Works,
    Messages,
    Library,
    Skills,
    Sessions,
}

impl SearchScope {
    pub(in crate::app) const ALL: [Self; 6] = [
        Self::All,
        Self::Works,
        Self::Messages,
        Self::Library,
        Self::Skills,
        Self::Sessions,
    ];

    pub(in crate::app) const fn label_key(self) -> &'static str {
        match self {
            Self::All => "search.scope_all",
            Self::Works => SECTION_WORKS,
            Self::Messages => SECTION_MESSAGES,
            Self::Library => SECTION_LIBRARY,
            Self::Skills => SECTION_SKILLS,
            Self::Sessions => SECTION_SESSIONS,
        }
    }

    pub(in crate::app) const fn step(self, delta: isize) -> Self {
        let len = Self::ALL.len().cast_signed();
        let idx = match self {
            Self::All => 0,
            Self::Works => 1,
            Self::Messages => 2,
            Self::Library => 3,
            Self::Skills => 4,
            Self::Sessions => 5,
        };
        let next = (idx + delta).rem_euclid(len).cast_unsigned();
        Self::ALL[next]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum SearchTarget {
    Work {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    Message {
        session_id: String,
        root_session_id: String,
        work_id: Option<String>,
        anchor: ChatHistoryAnchor,
        fold_boundary_id: Option<String>,
        title: String,
    },
    Session(String),
    Artifact(String),
    Skill,
    FoldSection,
    NavigateBoard,
    NavigateLibrary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct QuickSearchRow {
    pub(in crate::app) section_key: &'static str,
    pub(in crate::app) title: String,
    pub(in crate::app) subtitle: Option<String>,
    pub(in crate::app) badge: Option<String>,
    pub(in crate::app) a11y_label: String,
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

#[derive(Default)]
struct SearchHitsInput {
    precise: PreciseSearchResults,
    sessions: Vec<SessionSearchHit>,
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

/// Pure multi-token scorer used for library items and installed skills.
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

/// Returns `(work_limit, message_limit, session_limit)` for a trimmed query
/// emptiness flag and active [`SearchScope`].
const fn scope_caps(
    is_empty: bool,
    scope: SearchScope,
) -> (usize, usize, usize) {
    if is_empty {
        match scope {
            SearchScope::All => (MAX_RECENT_WORKS, 0, 0),
            SearchScope::Works => (MAX_EMPTY_SCOPED_HITS, 0, 0),
            SearchScope::Messages
            | SearchScope::Library
            | SearchScope::Skills => (0, 0, 0),
            SearchScope::Sessions => (0, 0, MAX_EMPTY_SCOPED_HITS),
        }
    } else {
        match scope {
            SearchScope::All => {
                (MAX_WORK_HITS, MAX_MESSAGE_HITS, MAX_SESSION_HITS)
            }
            SearchScope::Works => (MAX_SCOPED_HITS, 0, 0),
            SearchScope::Messages => (0, MAX_SCOPED_HITS, 0),
            SearchScope::Library | SearchScope::Skills => (0, 0, 0),
            SearchScope::Sessions => (0, 0, MAX_SCOPED_HITS),
        }
    }
}

/// Builds grouped, scored Quick Search rows from in-memory host projections.
pub(in crate::app) fn build_search_results(
    raw_query: &str,
    scope: SearchScope,
    sources: &QuickSearchSources<'_>,
) -> Vec<QuickSearchRow> {
    let query = raw_query.trim();
    let (work_cap, message_cap, session_cap) =
        scope_caps(query.is_empty(), scope);
    let precise = if work_cap > 0 || message_cap > 0 {
        if work_cap > 0 && !query.is_empty() {
            let owned_labels = localized_work_state_labels(sources.i18n);
            let label_refs: Vec<(ChildWorkState, &str)> = owned_labels
                .iter()
                .map(|(state, label)| (*state, label.as_str()))
                .collect();
            sources.agent.search_precise(
                query,
                work_cap,
                message_cap,
                &label_refs,
            )
        } else {
            sources
                .agent
                .search_precise(query, work_cap, message_cap, &[])
        }
    } else {
        PreciseSearchResults::default()
    };
    let sessions = if session_cap > 0 {
        if scope == SearchScope::All && !query.is_empty() {
            let mut covered_roots: HashSet<String> = HashSet::new();
            for hit in precise
                .works
                .iter()
                .filter(|hit| !is_hidden_internal_text(&hit.title))
                .take(work_cap)
            {
                covered_roots.insert(hit.root_session_id.clone());
            }
            for hit in precise
                .messages
                .iter()
                .filter(|hit| !is_hidden_internal_text(&hit.snippet))
                .take(message_cap)
            {
                covered_roots.insert(hit.root_session_id.clone());
            }
            sources.agent.search_sessions_excluding_roots(
                query,
                session_cap,
                &covered_roots,
            )
        } else {
            sources.agent.search_sessions(query, session_cap)
        }
    } else {
        Vec::new()
    };
    assemble_search_results(
        query,
        scope,
        SearchHitsInput { precise, sessions },
        sources.library_items,
        sources.installed_skills,
        sources.i18n,
    )
}

fn assemble_search_results(
    query: &str,
    scope: SearchScope,
    hits: SearchHitsInput,
    library_items: &[LibraryItem],
    installed_skills: &[InstalledSkill],
    i18n: &I18n,
) -> Vec<QuickSearchRow> {
    let (work_cap, message_cap, session_cap) =
        scope_caps(query.is_empty(), scope);
    if query.is_empty() {
        return build_empty_rows(
            scope,
            hits,
            library_items,
            installed_skills,
            i18n,
        );
    }

    let mut rows = Vec::new();

    // 1. Works (independent rows per work_id, never folded by root_session_id)
    if work_cap > 0 {
        rows.extend(build_work_rows(hits.precise.works, work_cap, i18n));
    }

    // 2. Messages (independent rows per message anchor, marking folded sections)
    if message_cap > 0 {
        rows.extend(build_message_rows(
            hits.precise.messages,
            message_cap,
            i18n,
        ));
    }

    // 3. Library deliverables (never deduplicated by filename)
    if matches!(scope, SearchScope::All | SearchScope::Library) {
        let cap = if scope == SearchScope::Library {
            MAX_SCOPED_HITS
        } else {
            MAX_LIBRARY_HITS
        };
        rows.extend(build_library_rows(query, library_items, cap, i18n));
    }

    // 4. Installed skills
    if matches!(scope, SearchScope::All | SearchScope::Skills) {
        let cap = if scope == SearchScope::Skills {
            MAX_SCOPED_HITS
        } else {
            MAX_SKILL_HITS
        };
        rows.extend(build_skill_rows(query, installed_skills, cap));
    }

    // 5. Legacy top-level sessions (multi-root fixtures; in `All`, skip roots
    //    already represented by surviving precise work/message hits to avoid
    //    folded-Router duplicate noise)
    if session_cap > 0 {
        let session_rows: Vec<QuickSearchRow> = {
            let covered_roots: HashSet<&str> = if scope == SearchScope::All {
                rows.iter()
                    .filter_map(|row| match &row.target {
                        SearchTarget::Work {
                            root_session_id, ..
                        }
                        | SearchTarget::Message {
                            root_session_id, ..
                        } => Some(root_session_id.as_str()),
                        _ => None,
                    })
                    .collect()
            } else {
                HashSet::new()
            };
            hits.sessions
                .into_iter()
                .filter(|hit| {
                    !is_hidden_internal_text(&hit.title)
                        && (scope == SearchScope::Sessions
                            || !covered_roots.contains(hit.session_id.as_str()))
                })
                .take(session_cap)
                .map(|hit| session_hit_row(hit, i18n))
                .collect()
        };
        rows.extend(session_rows);
    }

    rows
}

fn build_empty_rows(
    scope: SearchScope,
    hits: SearchHitsInput,
    library_items: &[LibraryItem],
    installed_skills: &[InstalledSkill],
    i18n: &I18n,
) -> Vec<QuickSearchRow> {
    let mut rows = Vec::new();
    match scope {
        SearchScope::All => {
            rows.extend(build_work_rows(
                hits.precise.works,
                MAX_RECENT_WORKS,
                i18n,
            ));
            rows.push(quick_action_row(
                i18n.t("chat.fold_section"),
                SearchTarget::FoldSection,
                10,
            ));
            rows.push(quick_action_row(
                i18n.t("dock.board"),
                SearchTarget::NavigateBoard,
                9,
            ));
            rows.push(quick_action_row(
                i18n.t("dock.library"),
                SearchTarget::NavigateLibrary,
                8,
            ));
        }
        SearchScope::Works => {
            rows.extend(build_work_rows(
                hits.precise.works,
                MAX_EMPTY_SCOPED_HITS,
                i18n,
            ));
        }
        SearchScope::Messages => {}
        SearchScope::Library => {
            let mut items: Vec<&LibraryItem> = library_items.iter().collect();
            items.sort_by(|a, b| {
                Reverse(a.delivered_at_ms)
                    .cmp(&Reverse(b.delivered_at_ms))
                    .then_with(|| a.id.cmp(&b.id))
            });
            let scored: Vec<(&LibraryItem, u32)> = items
                .into_iter()
                .take(MAX_EMPTY_SCOPED_HITS)
                .map(|item| (item, 10))
                .collect();
            rows.extend(render_library_rows(&scored, i18n));
        }
        SearchScope::Skills => {
            for skill in crate::app::skills::visible_installed(installed_skills)
                .take(MAX_EMPTY_SCOPED_HITS)
            {
                rows.push(skill_hit_row(skill, 10));
            }
        }
        SearchScope::Sessions => {
            for hit in hits
                .sessions
                .into_iter()
                .filter(|hit| !is_hidden_internal_text(&hit.title))
                .take(MAX_EMPTY_SCOPED_HITS)
            {
                rows.push(session_hit_row(hit, i18n));
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use flowy_agent::{
        ChatHistoryAnchor, ChatHistoryRowKind, ChildWorkState, InstallOrigin,
        InstalledSkill, MessageSearchHit, PreciseSearchResults,
        SessionSearchHit, WorkSearchHit,
    };
    use flowy_library::{ArtifactAvailability, Category, LibraryItem};
    use flowy_skills::SkillId;

    use super::super::row_projection::ALL_WORK_STATES;
    use super::{
        MAX_EMPTY_SCOPED_HITS, MAX_MESSAGE_HITS, MAX_RECENT_WORKS,
        MAX_SCOPED_HITS, MAX_SESSION_HITS, MAX_WORK_HITS, QuickSearchRow,
        SECTION_LIBRARY, SECTION_MESSAGES, SECTION_SESSIONS, SECTION_SKILLS,
        SECTION_WORKS, SearchHitsInput, SearchScope, SearchTarget,
        assemble_search_results, highlight_byte_ranges_tokens,
        localized_work_state_labels, scope_caps, score_fields,
        scroll_child_index_for_row, tokenize_query,
    };
    use crate::i18n::{I18n, Locale};

    fn test_i18n(locale: Locale) -> I18n {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(locale);
        i18n
    }

    fn highlight_byte_ranges(
        text: &str,
        query: &str,
    ) -> Vec<std::ops::Range<usize>> {
        let tokens = tokenize_query(query);
        highlight_byte_ranges_tokens(text, &tokens)
    }

    fn sample_work(
        work_id: &str,
        root_session_id: &str,
        title: &str,
        state: ChildWorkState,
        workspace: Option<&str>,
        snippet: Option<&str>,
    ) -> WorkSearchHit {
        WorkSearchHit {
            work_id: work_id.to_owned(),
            root_session_id: root_session_id.to_owned(),
            title: title.to_owned(),
            state,
            updated_at: 1_760_000_000,
            workspace_root: workspace.map(PathBuf::from),
            snippet: snippet.map(str::to_owned),
            score: 100,
        }
    }

    fn sample_message(
        session_id: &str,
        root_session_id: &str,
        work_id: Option<&str>,
        message_id: &str,
        turn_index: usize,
        snippet: &str,
        fold_boundary_id: Option<&str>,
    ) -> MessageSearchHit {
        MessageSearchHit {
            session_id: session_id.to_owned(),
            root_session_id: root_session_id.to_owned(),
            work_id: work_id.map(str::to_owned),
            session_title: "主对话".to_owned(),
            message_id: message_id.to_owned(),
            row_kind: ChatHistoryRowKind::User,
            turn_index,
            anchor: ChatHistoryAnchor::Message {
                kind: Some(ChatHistoryRowKind::User),
                id: message_id.to_owned(),
            },
            in_folded_section: fold_boundary_id.is_some(),
            fold_boundary_id: fold_boundary_id.map(str::to_owned),
            updated_at: 1_760_000_000,
            snippet: snippet.to_owned(),
            score: 90,
        }
    }

    fn sample_library_item(
        id: &str,
        title: &str,
        original_name: &str,
        source_title: &str,
        extension: &str,
        category: Category,
        media_type: Option<&str>,
    ) -> LibraryItem {
        LibraryItem {
            id: id.to_owned(),
            title: title.to_owned(),
            original_name: original_name.to_owned(),
            description: String::new(),
            category,
            date: String::new(),
            time: String::new(),
            pending: false,
            preview: None,
            size_bytes: None,
            extension: extension.to_owned(),
            media_type: media_type.map(str::to_owned),
            delivered_at_ms: 1_760_000_000_000,
            delivered_date: String::new(),
            delivered_time: String::new(),
            source_session_id: "sess-1".to_owned(),
            source_title: source_title.to_owned(),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: ArtifactAvailability::Available,
            override_used: false,
        }
    }

    fn sample_skill(slug: &str, name: &str, desc: &str) -> InstalledSkill {
        InstalledSkill {
            id: SkillId {
                owner_handle: "flowy".to_owned(),
                slug: slug.to_owned(),
                version: "1.0.0".to_owned(),
            },
            name: name.to_owned(),
            description: desc.to_owned(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: PathBuf::from("skills"),
            skill_path: PathBuf::from("skills/SKILL.md"),
            content: String::new(),
            auto_invoke: false,
            scripts_enabled: false,
            origin: InstallOrigin::Community,
            latest_version: None,
        }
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
        let text = "Q3 销售周报 Revenue_Deck.pptx";
        let ranges = highlight_byte_ranges(text, "周报 deck");
        let matched: Vec<&str> =
            ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(matched, vec!["周报", "Deck"]);

        let overlap = "abcdef";
        let merged = highlight_byte_ranges(overlap, "abc bcd");
        assert_eq!(merged, vec![0..4]);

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
        assert_eq!(SearchScope::ALL.len(), 6);
        assert_eq!(SearchScope::All.step(1), SearchScope::Works);
        assert_eq!(SearchScope::Works.step(1), SearchScope::Messages);
        assert_eq!(SearchScope::Messages.step(1), SearchScope::Library);
        assert_eq!(SearchScope::Library.step(1), SearchScope::Skills);
        assert_eq!(SearchScope::Skills.step(1), SearchScope::Sessions);
        assert_eq!(SearchScope::Sessions.step(1), SearchScope::All);
        assert_eq!(SearchScope::All.step(-1), SearchScope::Sessions);
    }

    #[test]
    fn scope_caps_match_a2_contract() {
        assert_eq!(
            scope_caps(true, SearchScope::All),
            (MAX_RECENT_WORKS, 0, 0)
        );
        assert_eq!(
            scope_caps(true, SearchScope::Works),
            (MAX_EMPTY_SCOPED_HITS, 0, 0)
        );
        assert_eq!(scope_caps(true, SearchScope::Messages), (0, 0, 0));
        assert_eq!(
            scope_caps(true, SearchScope::Sessions),
            (0, 0, MAX_EMPTY_SCOPED_HITS)
        );
        assert_eq!(
            scope_caps(false, SearchScope::All),
            (MAX_WORK_HITS, MAX_MESSAGE_HITS, MAX_SESSION_HITS)
        );
        assert_eq!(
            scope_caps(false, SearchScope::Works),
            (MAX_SCOPED_HITS, 0, 0)
        );
        assert_eq!(
            scope_caps(false, SearchScope::Messages),
            (0, MAX_SCOPED_HITS, 0)
        );
        assert_eq!(scope_caps(false, SearchScope::Library), (0, 0, 0));
        assert_eq!(
            scope_caps(false, SearchScope::Sessions),
            (0, 0, MAX_SCOPED_HITS)
        );
    }

    #[test]
    fn scroll_child_index_counts_preceding_section_headers() {
        let row = |section_key: &'static str, title: &str| QuickSearchRow {
            section_key,
            title: title.to_owned(),
            subtitle: None,
            badge: None,
            a11y_label: title.to_owned(),
            target: SearchTarget::FoldSection,
            score: 10,
        };
        let rows = vec![
            row(SECTION_WORKS, "A"),
            row(SECTION_WORKS, "B"),
            row("search.group_actions", "C"),
        ];
        assert_eq!(scroll_child_index_for_row(&rows, 0), 0);
        assert_eq!(scroll_child_index_for_row(&rows, 1), 2);
        assert_eq!(scroll_child_index_for_row(&rows, 2), 4);
    }

    #[test]
    fn d08_duplicate_works_under_same_root_stay_distinct_and_disambiguated() {
        let i18n = test_i18n(Locale::ZhCn);
        let hits = SearchHitsInput {
            precise: PreciseSearchResults {
                works: vec![
                    sample_work(
                        "work-0000aaaa",
                        "root-1",
                        "核对青禾报价",
                        ChildWorkState::Running,
                        Some("/tmp/project-alpha"),
                        Some("正在核对第一版"),
                    ),
                    sample_work(
                        "work-0000bbbb",
                        "root-1",
                        "核对青禾报价",
                        ChildWorkState::AwaitingApproval,
                        Some("/tmp/project-beta"),
                        None,
                    ),
                ],
                messages: Vec::new(),
            },
            sessions: vec![SessionSearchHit {
                session_id: "root-1".to_owned(),
                title: "主对话".to_owned(),
                project_id: None,
                workspace_root: None,
                updated_at: 1_760_000_000,
                pinned: false,
                archived: false,
                snippet: Some("folded worker hit".to_owned()),
                score: 100,
            }],
        };

        let rows = assemble_search_results(
            "青禾",
            SearchScope::All,
            hits,
            &[],
            &[],
            &i18n,
        );
        // Both works stay independent; folded `root-1` session row is suppressed.
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.section_key == SECTION_WORKS));
        assert_ne!(rows[0].title, rows[1].title);
        assert!(rows[0].title.contains("0000aaaa"), "{}", rows[0].title);
        assert!(rows[1].title.contains("0000bbbb"), "{}", rows[1].title);
        assert_ne!(rows[0].a11y_label, rows[1].a11y_label);
        assert_eq!(rows[0].badge.as_deref(), Some("运行中"));
        assert_eq!(rows[1].badge.as_deref(), Some("待确认放行"));
        assert!(
            rows[0]
                .subtitle
                .as_deref()
                .is_some_and(|s| s.contains("project-alpha"))
        );
        assert!(
            rows[1]
                .subtitle
                .as_deref()
                .is_some_and(|s| s.contains("project-beta"))
        );
        assert_eq!(
            rows[0].target,
            SearchTarget::Work {
                root_session_id: "root-1".to_owned(),
                work_id: "work-0000aaaa".to_owned(),
                title: "核对青禾报价".to_owned(),
            }
        );
        assert_eq!(
            rows[1].target,
            SearchTarget::Work {
                root_session_id: "root-1".to_owned(),
                work_id: "work-0000bbbb".to_owned(),
                title: "核对青禾报价".to_owned(),
            }
        );
    }

    #[test]
    fn d08_duplicate_artifacts_never_deduped_and_match_type_and_skills() {
        let i18n = test_i18n(Locale::ZhCn);
        let items = vec![
            sample_library_item(
                "art-1111aaaa",
                "报价单.xlsx",
                "quote-v1.xlsx",
                "青禾一期",
                "xlsx",
                Category::Table,
                Some(
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
            ),
            sample_library_item(
                "art-2222bbbb",
                "报价单.xlsx",
                "quote-v2.xlsx",
                "青禾二期",
                "xlsx",
                Category::Table,
                Some(
                    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ),
            ),
        ];
        let mut builtin = sample_skill("excel", "报价", "报价表");
        builtin.origin = InstallOrigin::Official;
        let skills = vec![
            builtin,
            sample_skill("quote-check", "报价核对", "校验报价表"),
        ];

        let suggestions = assemble_search_results(
            "",
            SearchScope::Skills,
            SearchHitsInput::default(),
            &items,
            &skills,
            &i18n,
        );
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].title, "报价核对");

        let rows = assemble_search_results(
            "报价",
            SearchScope::All,
            SearchHitsInput::default(),
            &items,
            &skills,
            &i18n,
        );
        let lib_rows: Vec<&QuickSearchRow> = rows
            .iter()
            .filter(|r| r.section_key == SECTION_LIBRARY)
            .collect();
        assert_eq!(lib_rows.len(), 2);
        assert_ne!(lib_rows[0].title, lib_rows[1].title);
        assert_ne!(lib_rows[0].a11y_label, lib_rows[1].a11y_label);
        assert_eq!(
            lib_rows[0].target,
            SearchTarget::Artifact("art-1111aaaa".to_owned())
        );
        assert_eq!(
            lib_rows[1].target,
            SearchTarget::Artifact("art-2222bbbb".to_owned())
        );
        assert!(
            lib_rows[0]
                .subtitle
                .as_deref()
                .is_some_and(|s| s.contains("青禾一期"))
        );
        assert!(
            lib_rows[1]
                .subtitle
                .as_deref()
                .is_some_and(|s| s.contains("青禾二期"))
        );
        assert_eq!(lib_rows[0].badge.as_deref(), Some("XLSX"));
        assert_eq!(
            rows.iter()
                .filter(|r| r.section_key == SECTION_SKILLS)
                .count(),
            1
        );
        assert!(rows.iter().any(|r| r.section_key == SECTION_SKILLS
            && r.target == SearchTarget::Skill));

        // Localized category and MIME type matching.
        let by_cat = assemble_search_results(
            &i18n.t(Category::Table.key()),
            SearchScope::Library,
            SearchHitsInput::default(),
            &items,
            &skills,
            &i18n,
        );
        assert_eq!(by_cat.len(), 2);

        let by_mime = assemble_search_results(
            "spreadsheetml",
            SearchScope::Library,
            SearchHitsInput::default(),
            &items,
            &skills,
            &i18n,
        );
        assert_eq!(by_mime.len(), 2);
    }

    #[test]
    fn d08_duplicate_messages_stay_separate_and_mark_folded_sections() {
        let i18n = test_i18n(Locale::ZhCn);
        let hits = SearchHitsInput {
            precise: PreciseSearchResults {
                works: Vec::new(),
                messages: vec![
                    sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-1111aaaa",
                        1,
                        "把税率改成 6%",
                        Some("turn-end-3"),
                    ),
                    sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-2222bbbb",
                        7,
                        "把税率改成 6%",
                        None,
                    ),
                    sample_message(
                        "work-9",
                        "root-1",
                        Some("work-9"),
                        "msg-3333cccc",
                        0,
                        "把税率改成 6%",
                        None,
                    ),
                ],
            },
            sessions: Vec::new(),
        };

        let rows = assemble_search_results(
            "6%",
            SearchScope::Messages,
            hits,
            &[],
            &[],
            &i18n,
        );
        assert_eq!(rows.len(), 3);
        let unique_titles: HashSet<&str> =
            rows.iter().map(|r| r.title.as_str()).collect();
        let unique_a11y: HashSet<&str> =
            rows.iter().map(|r| r.a11y_label.as_str()).collect();
        assert_eq!(unique_titles.len(), 3);
        assert_eq!(unique_a11y.len(), 3);
        assert_eq!(rows[0].badge.as_deref(), Some("已收起"));
        assert_eq!(rows[1].badge, None);
        assert_eq!(rows[2].badge.as_deref(), Some("任务"));
        assert!(matches!(
            &rows[0].target,
            SearchTarget::Message {
                fold_boundary_id: Some(boundary),
                anchor: ChatHistoryAnchor::Message { id, .. },
                ..
            } if boundary == "turn-end-3" && id == "msg-1111aaaa"
        ));
        assert!(matches!(
            &rows[2].target,
            SearchTarget::Message {
                session_id,
                work_id: Some(wid),
                fold_boundary_id: None,
                ..
            } if session_id == "work-9" && wid == "work-9"
        ));
    }

    #[test]
    fn d08_empty_query_omits_new_task_and_exposes_fold_section() {
        for locale in [Locale::ZhCn, Locale::En] {
            let i18n = test_i18n(locale);
            let hits = SearchHitsInput {
                precise: PreciseSearchResults {
                    works: vec![sample_work(
                        "work-1",
                        "root-1",
                        "核对青禾报价",
                        ChildWorkState::Running,
                        None,
                        None,
                    )],
                    messages: vec![sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-1",
                        0,
                        "should not appear on empty query",
                        None,
                    )],
                },
                sessions: Vec::new(),
            };
            let rows = assemble_search_results(
                "",
                SearchScope::All,
                hits,
                &[],
                &[],
                &i18n,
            );
            assert!(rows.iter().all(|r| r.section_key != SECTION_MESSAGES));
            let retired_label = i18n.t("dock.new_task");
            assert!(rows.iter().all(|r| r.title != retired_label));
            let fold = rows
                .iter()
                .find(|r| r.target == SearchTarget::FoldSection)
                .expect("empty query should expose FoldSection quick action");
            assert!(!fold.title.is_empty() && !fold.title.contains('.'));
            assert!(
                rows.iter().any(|r| r.target == SearchTarget::NavigateBoard)
            );
            assert!(
                rows.iter()
                    .any(|r| r.target == SearchTarget::NavigateLibrary)
            );
        }
    }

    #[test]
    fn d08_localized_work_state_labels_cover_all_states_without_raw_keys() {
        for (locale, expected_running) in
            [(Locale::ZhCn, "运行中"), (Locale::En, "Running")]
        {
            let i18n = test_i18n(locale);
            let labels = localized_work_state_labels(&i18n);
            assert_eq!(labels.len(), ALL_WORK_STATES.len());
            for (_, label) in &labels {
                assert_ne!(
                    label.trim(),
                    "",
                    "empty localized state label for {locale:?}"
                );
                assert!(
                    !label.contains('.'),
                    "raw i18n key leaked for {locale:?}: {label}"
                );
            }
            assert!(
                labels.iter().any(|(s, l)| *s == ChildWorkState::Running
                    && l == expected_running)
            );
        }
    }

    #[test]
    fn d08_hidden_internal_events_and_secrets_never_leak() {
        let i18n = test_i18n(Locale::ZhCn);
        let secret = "sk-live-1234567890abcdef";
        let mut hidden_tool = sample_message(
            "root-1",
            "root-1",
            None,
            "msg-tool",
            0,
            "internal tool call output",
            None,
        );
        hidden_tool.row_kind = ChatHistoryRowKind::ToolCall;
        let hits = SearchHitsInput {
            precise: PreciseSearchResults {
                works: vec![
                    sample_work(
                        "work-internal",
                        "root-1",
                        "[WorkEventBatch] internal",
                        ChildWorkState::Running,
                        None,
                        None,
                    ),
                    sample_work(
                        "work-secret",
                        "root-1",
                        &format!("核对配置 {secret}"),
                        ChildWorkState::Running,
                        None,
                        Some(&format!("token={secret}")),
                    ),
                ],
                messages: vec![
                    sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-sys-1",
                        0,
                        "[ScopeApproved] allow /tmp",
                        None,
                    ),
                    sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-sys-2",
                        1,
                        "[已确认修改目标：foo]",
                        None,
                    ),
                    sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-sys-3",
                        2,
                        "[Scheduled automation result: ok]",
                        None,
                    ),
                    hidden_tool,
                    sample_message(
                        "root-1",
                        "root-1",
                        None,
                        "msg-secret",
                        3,
                        &format!("配置 {secret}"),
                        None,
                    ),
                ],
            },
            sessions: Vec::new(),
        };
        let items = vec![sample_library_item(
            "art-secret",
            &format!("密钥 {secret}"),
            "notes.txt",
            "安全",
            "txt",
            Category::Document,
            Some("text/plain"),
        )];

        let rows = assemble_search_results(
            "配置",
            SearchScope::All,
            hits,
            &items,
            &[],
            &i18n,
        );
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert!(!row.title.contains(secret), "{}", row.title);
            assert!(!row.a11y_label.contains(secret), "{}", row.a11y_label);
            assert!(
                !row.subtitle.as_deref().unwrap_or_default().contains(secret),
                "{:?}",
                row.subtitle
            );
            assert!(
                !row.title.contains("WorkEventBatch")
                    && !row.title.contains("ScopeApproved")
                    && !row.title.contains("已确认修改目标")
                    && !row.title.contains("Scheduled automation result")
                    && !row.title.contains("internal tool call")
            );
        }

        // Querying by raw secret must not match redacted library metadata.
        let secret_rows = assemble_search_results(
            secret,
            SearchScope::Library,
            SearchHitsInput::default(),
            &items,
            &[],
            &i18n,
        );
        assert!(
            secret_rows.is_empty(),
            "secret literal must not match: {secret_rows:?}"
        );
    }

    #[test]
    fn legacy_sessions_remain_discoverable_when_uncovered_or_scoped() {
        let i18n = test_i18n(Locale::En);
        let session = SessionSearchHit {
            session_id: "legacy-1".to_owned(),
            title: "Invoice Audit".to_owned(),
            project_id: None,
            workspace_root: Some(PathBuf::from("/tmp/acme-billing-repo")),
            updated_at: 1_760_000_000,
            pinned: false,
            archived: false,
            snippet: None,
            score: 90,
        };
        let all_rows = assemble_search_results(
            "acme-billing",
            SearchScope::All,
            SearchHitsInput {
                precise: PreciseSearchResults::default(),
                sessions: vec![session.clone()],
            },
            &[],
            &[],
            &i18n,
        );
        assert_eq!(all_rows.len(), 1);
        assert_eq!(all_rows[0].section_key, SECTION_SESSIONS);
        assert_eq!(
            all_rows[0].target,
            SearchTarget::Session("legacy-1".to_owned())
        );

        let scoped_rows = assemble_search_results(
            "",
            SearchScope::Sessions,
            SearchHitsInput {
                precise: PreciseSearchResults::default(),
                sessions: vec![session],
            },
            &[],
            &[],
            &i18n,
        );
        assert_eq!(scoped_rows.len(), 1);
        assert_eq!(scoped_rows[0].section_key, SECTION_SESSIONS);
    }
}
