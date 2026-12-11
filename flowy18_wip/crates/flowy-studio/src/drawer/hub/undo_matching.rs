//! Pure path matcher pairing active session WAL undo anchors against
//! Workbench Hub deliverable rows and published artifact rows without
//! false-matching unrelated files across different directories.

use std::collections::HashMap;

use flowy_studio_ports::UndoTargetSummary;

use crate::feed::DeliverableItem;
use crate::library::LibraryItem;

pub(super) struct MatchedDrawerUndoTargets<'a> {
    /// Matched undo anchor for each index in `deliverables`.
    pub(super) by_deliverable: Vec<Option<&'a UndoTargetSummary>>,
    /// Matched undo anchor for each index in `published`.
    pub(super) by_published: Vec<Option<&'a UndoTargetSummary>>,
    /// Remaining session WAL undo anchors not matched to any visible row.
    pub(super) unmatched: Vec<&'a UndoTargetSummary>,
}

fn is_absolute_key(key: &str) -> bool {
    key.starts_with('/')
        || (key.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && key.as_bytes().get(1) == Some(&b':')
            && key.as_bytes().get(2) == Some(&b'/'))
}

fn paths_match_relative_suffix(a_key: &str, b_key: &str) -> bool {
    if a_key.is_empty() || b_key.is_empty() {
        return false;
    }
    let a_abs = is_absolute_key(a_key);
    let b_abs = is_absolute_key(b_key);
    if a_abs == b_abs {
        return false;
    }
    let (abs, rel) = if a_abs {
        (a_key, b_key)
    } else {
        (b_key, a_key)
    };
    rel.contains('/')
        && abs
            .strip_suffix(rel)
            .is_some_and(|prefix| prefix.ends_with('/'))
}

fn basename_key(path: &str) -> String {
    let base = crate::ports::basename(path);
    crate::ports::canonical_path_key(&base)
}

fn increment_count(counts: &mut HashMap<String, usize>, key: &str) {
    if !key.is_empty() {
        *counts.entry(key.to_owned()).or_insert(0) += 1;
    }
}

/// Pairs each session WAL [`UndoTargetSummary`] against visible deliverable and
/// published-artifact rows.
///
/// - Deliverables match first by exact normalized path or multi-segment
///   relative suffix (`team_a/report.md` against `D:\ws\team_a\report.md`).
/// - Unique basename fallback applies only when at least one path carries no
///   directory prefix (so `team_a/report.md` never false-matches
///   `team_b/report.md`).
/// - Published artifacts (`LibraryItem`, basename-only) match only when the
///   basename is strictly unique across both `published` and `undo_targets`.
pub(super) fn match_drawer_undo_targets<'a>(
    deliverables: &[DeliverableItem],
    published: &[LibraryItem],
    undo_targets: &'a [UndoTargetSummary],
) -> MatchedDrawerUndoTargets<'a> {
    let mut by_deliverable: Vec<Option<&'a UndoTargetSummary>> =
        vec![None; deliverables.len()];
    let mut by_published: Vec<Option<&'a UndoTargetSummary>> =
        vec![None; published.len()];
    if undo_targets.is_empty() {
        return MatchedDrawerUndoTargets {
            by_deliverable,
            by_published,
            unmatched: Vec::new(),
        };
    }

    let deliv_keys: Vec<String> = deliverables
        .iter()
        .map(|item| crate::ports::canonical_path_key(&item.entry.path))
        .collect();
    let deliv_bases: Vec<String> = deliverables
        .iter()
        .map(|item| basename_key(&item.entry.path))
        .collect();
    let target_keys: Vec<String> = undo_targets
        .iter()
        .map(|target| crate::ports::canonical_path_key(&target.display_path))
        .collect();
    let target_bases: Vec<String> = undo_targets
        .iter()
        .map(|target| basename_key(&target.display_path))
        .collect();

    let mut deliv_base_counts = HashMap::new();
    for base in &deliv_bases {
        increment_count(&mut deliv_base_counts, base);
    }
    let mut target_base_counts = HashMap::new();
    for base in &target_bases {
        increment_count(&mut target_base_counts, base);
    }

    let mut matched_target = vec![false; undo_targets.len()];

    // Pass 1a: exact normalized path equality strictly first (unambiguous 1-to-1).
    for (i, d_key) in deliv_keys.iter().enumerate() {
        if d_key.is_empty() {
            continue;
        }
        if let Some(j) =
            target_keys.iter().enumerate().find_map(|(j, t_key)| {
                (!matched_target[j] && t_key == d_key).then_some(j)
            })
        {
            by_deliverable[i] = Some(&undo_targets[j]);
            matched_target[j] = true;
        }
    }

    // Pass 1b: multi-segment relative suffix match ONLY when strictly unique on
    // both sides among remaining unmatched deliverables and targets (fail-closed
    // to full-path `unmatched` WAL rows whenever ambiguous).
    let mut suffix_pairs: Vec<(usize, usize)> = Vec::new();
    let mut deliv_suffix_hits = vec![0usize; deliverables.len()];
    let mut target_suffix_hits = vec![0usize; undo_targets.len()];
    for (i, d_key) in deliv_keys.iter().enumerate() {
        if by_deliverable[i].is_some() {
            continue;
        }
        for (j, t_key) in target_keys.iter().enumerate() {
            if !matched_target[j] && paths_match_relative_suffix(d_key, t_key) {
                suffix_pairs.push((i, j));
                deliv_suffix_hits[i] += 1;
                target_suffix_hits[j] += 1;
            }
        }
    }
    for (i, j) in suffix_pairs {
        if deliv_suffix_hits[i] == 1 && target_suffix_hits[j] == 1 {
            by_deliverable[i] = Some(&undo_targets[j]);
            matched_target[j] = true;
        }
    }

    // Pass 2: unique basename fallback strictly when at least one side has no
    // directory prefix (never cross-matching `team_a/report.md` vs `team_b/report.md`).
    for (i, d_key) in deliv_keys.iter().enumerate() {
        if by_deliverable[i].is_some() {
            continue;
        }
        let d_base = &deliv_bases[i];
        if d_base.is_empty()
            || deliv_base_counts.get(d_base).copied().unwrap_or(0) != 1
            || target_base_counts.get(d_base).copied().unwrap_or(0) != 1
        {
            continue;
        }
        if let Some(j) =
            target_bases.iter().enumerate().find_map(|(j, t_base)| {
                (!matched_target[j] && t_base == d_base).then_some(j)
            })
            && (!d_key.contains('/') || !target_keys[j].contains('/'))
        {
            by_deliverable[i] = Some(&undo_targets[j]);
            matched_target[j] = true;
        }
    }

    // Pass 3: match published LibraryItem rows by unique `original_name` or `title`.
    let pub_candidates: Vec<(String, String)> = published
        .iter()
        .map(|item| {
            (basename_key(&item.original_name), basename_key(&item.title))
        })
        .collect();
    let mut pub_name_counts = HashMap::new();
    for (orig, title) in &pub_candidates {
        increment_count(&mut pub_name_counts, orig);
        if title != orig {
            increment_count(&mut pub_name_counts, title);
        }
    }
    for (i, (orig, title)) in pub_candidates.iter().enumerate() {
        let candidate = [orig, title].into_iter().find(|key| {
            !key.is_empty()
                && pub_name_counts.get(*key).copied().unwrap_or(0) == 1
                && target_base_counts.get(*key).copied().unwrap_or(0) == 1
        });
        if let Some(key) = candidate
            && let Some(j) =
                target_bases.iter().position(|t_base| t_base == key)
        {
            by_published[i] = Some(&undo_targets[j]);
            matched_target[j] = true;
        }
    }

    let unmatched = undo_targets
        .iter()
        .enumerate()
        .filter_map(|(j, target)| (!matched_target[j]).then_some(target))
        .collect();

    MatchedDrawerUndoTargets {
        by_deliverable,
        by_published,
        unmatched,
    }
}

#[cfg(test)]
mod tests {
    use flowy_agent::{FileChangeKind, FileEntry};
    use flowy_studio_ports::UndoTargetSummary;

    use super::match_drawer_undo_targets;
    use crate::feed::DeliverableItem;
    use crate::library::{ArtifactAvailability, Category, LibraryItem};

    fn make_deliv(path: &str) -> DeliverableItem {
        DeliverableItem {
            entry: FileEntry {
                path: path.into(),
                change: FileChangeKind::Update,
                added: 1,
                removed: 0,
                binary: false,
            },
            badge: None,
        }
    }

    fn make_published(
        id: &str,
        original_name: &str,
        title: &str,
    ) -> LibraryItem {
        LibraryItem {
            id: id.into(),
            title: title.into(),
            original_name: original_name.into(),
            description: String::new(),
            category: Category::Document,
            date: String::new(),
            time: String::new(),
            pending: false,
            preview: None,
            size_bytes: Some(128),
            extension: "md".into(),
            media_type: None,
            delivered_at_ms: 0,
            delivered_date: String::new(),
            delivered_time: String::new(),
            source_session_id: "s-1".into(),
            source_title: String::new(),
            source_deleted: false,
            source_unavailable: false,
            favorite: false,
            availability: ArtifactAvailability::Available,
            override_used: false,
        }
    }

    #[test]
    fn matches_normalized_relative_and_unique_published_without_cross_dir_false_match()
     {
        let delivs = vec![
            make_deliv("team_a/report.md"),
            make_deliv("D:\\ws\\team_b\\notes.md"),
        ];
        let published =
            vec![make_published("art-1", "demo_pitch.pptx", "Demo")];
        let targets = vec![
            UndoTargetSummary::new("task-1", r"\\?\D:\ws\team_a\report.md", 4),
            UndoTargetSummary::new("task-2", r"D:\ws\other\notes.md", 7),
            UndoTargetSummary::new("task-3", "/work/demo_pitch.pptx", 2),
            UndoTargetSummary::new("task-4", "scratch/inline_edit.txt", 9),
        ];

        let matched = match_drawer_undo_targets(&delivs, &published, &targets);
        // `team_a/report.md` matches `\\?\D:\ws\team_a\report.md` via normalized suffix.
        assert_eq!(
            matched.by_deliverable[0].map(|t| t.task_id.as_str()),
            Some("task-1")
        );
        // `D:\ws\team_b\notes.md` MUST NOT false-match `D:\ws\other\notes.md`!
        assert_eq!(matched.by_deliverable[1], None);
        // Published artifact matches unique `demo_pitch.pptx` via `original_name`.
        assert_eq!(
            matched.by_published[0].map(|t| t.task_id.as_str()),
            Some("task-3")
        );
        // Unmatched contains both the cross-dir `other/notes.md` and `inline_edit.txt`.
        let unmatched_ids: Vec<&str> = matched
            .unmatched
            .iter()
            .map(|t| t.task_id.as_str())
            .collect();
        assert_eq!(unmatched_ids, vec!["task-2", "task-4"]);
    }

    #[test]
    fn ambiguous_duplicate_basenames_never_attach_to_published_row() {
        let published = vec![make_published("art-1", "report.md", "Report")];
        let targets = vec![
            UndoTargetSummary::new("task-a", "team_a/report.md", 1),
            UndoTargetSummary::new("task-b", "team_b/report.md", 2),
        ];

        let matched = match_drawer_undo_targets(&[], &published, &targets);
        assert_eq!(matched.by_published[0], None);
        assert_eq!(matched.unmatched.len(), 2);
    }

    #[test]
    fn ambiguous_nested_relative_suffixes_fail_closed_and_never_shadow_exact() {
        // Hostile case 1: nested suffix `archive/team_a/report.md` vs `team_a/report.md`
        // must fail closed to full-path unmatched WAL rows instead of binding the wrong file.
        let delivs = vec![
            make_deliv("team_a/report.md"),
            make_deliv("archive/team_a/report.md"),
        ];
        let targets = vec![
            UndoTargetSummary::new(
                "task-archive-newer",
                r"D:\ws\archive\team_a\report.md",
                9,
            ),
            UndoTargetSummary::new("task-team-a", r"D:\ws\team_a\report.md", 4),
        ];
        let matched = match_drawer_undo_targets(&delivs, &[], &targets);
        assert_eq!(
            matched.by_deliverable[0], None,
            "team_a/report.md matches both targets and must fail closed"
        );
        assert_eq!(
            matched.by_deliverable[1], None,
            "archive/team_a/report.md shares target 0 with team_a/report.md and must fail closed"
        );
        assert_eq!(matched.unmatched.len(), 2);

        // Hostile case 2: an earlier nested suffix target must never shadow an exact match.
        let exact_delivs = vec![make_deliv(r"D:\ws\team_a\report.md")];
        let exact_matched =
            match_drawer_undo_targets(&exact_delivs, &[], &targets);
        assert_eq!(
            exact_matched.by_deliverable[0].map(|t| t.task_id.as_str()),
            Some("task-team-a")
        );
        assert_eq!(
            exact_matched
                .unmatched
                .iter()
                .map(|t| t.task_id.as_str())
                .collect::<Vec<_>>(),
            vec!["task-archive-newer"]
        );
    }
}
