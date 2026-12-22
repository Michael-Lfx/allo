//! Persistent section-fold display grouping, toggle bar rendering, and
//! projection remapping for [`super::ChatFeed`].
//!
//! Orthogonal to per-turn process-block folding (`crate::history::Projection`)
//! and H1 sliding-window pagination: boundaries come from `flowy-agent`, UI
//! expand/collapse state stays transient in memory per session, and zero model
//! calls, memory writes, or per-paint full-history scans occur.

use std::collections::{HashMap, HashSet};

use flowy_agent::{ChatLine, FoldBoundary};
use flowy_i18n::I18n;
use flowy_ui::{self as theme, ResolvedTheme};
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use super::ChatFeed;
use crate::history::Projection;

const MAX_PREVIEW_CHARS: usize = 48;

/// Caller-supplied labels for folded section toggle bars.
///
/// Defaults reuse existing verified `flowy-i18n` keys until dedicated A2 copy
/// keys are merged into `flowy-i18n/locales/*.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::feed) struct FoldSectionLabels {
    pub expand: String,
    pub collapse: String,
    pub pending: String,
}

impl FoldSectionLabels {
    #[must_use]
    pub fn from_i18n(i18n: &I18n) -> Self {
        Self {
            expand: i18n.t("chat.fold_section_expand"),
            collapse: i18n.t("chat.fold_section_collapse"),
            pending: i18n.t("chat.fold_section_pending"),
        }
    }
}

/// Display metadata attached to the first visible row of a folded section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::feed) struct SectionBar {
    pub(in crate::feed) end_turn_id: String,
    pub(in crate::feed) turn_count: usize,
    pub(in crate::feed) preview: String,
    pub(in crate::feed) expanded: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::feed) struct SectionFoldLayout {
    pub(in crate::feed) bars: HashMap<usize, SectionBar>,
    pub(in crate::feed) row_turns: Vec<Option<usize>>,
}

#[derive(Clone, Debug)]
struct ResolvedBoundary<'a> {
    end_turn_id: &'a str,
    end_turn: usize,
}

fn stable_user_turn_id(line: &ChatLine, global_turn: usize) -> String {
    if let ChatLine::User {
        message_id: Some(id),
        ..
    } = line
    {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    format!("turn:{global_turn}")
}

fn compact_preview(raw: &str) -> String {
    let mut collapsed = String::new();
    for word in raw.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
        if collapsed.chars().count() > MAX_PREVIEW_CHARS {
            break;
        }
    }
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= MAX_PREVIEW_CHARS {
        collapsed
    } else {
        let head: String = chars[..MAX_PREVIEW_CHARS].iter().collect();
        format!("{}\u{2026}", head.trim_end())
    }
}

fn resolve_sorted_boundaries<'a>(
    boundaries: &'a [FoldBoundary],
    id_to_turn: &HashMap<String, usize>,
) -> Vec<ResolvedBoundary<'a>> {
    let mut resolved: Vec<ResolvedBoundary<'a>> = boundaries
        .iter()
        .filter(|boundary| !boundary.end_turn_id.trim().is_empty())
        .map(|boundary| ResolvedBoundary {
            end_turn_id: boundary.end_turn_id.as_str(),
            end_turn: id_to_turn
                .get(boundary.end_turn_id.as_str())
                .copied()
                .unwrap_or(boundary.end_turn_index),
        })
        .collect();
    resolved.sort_by(|a, b| {
        a.end_turn
            .cmp(&b.end_turn)
            .then_with(|| a.end_turn_id.cmp(b.end_turn_id))
    });
    let mut seen_ids: HashSet<&str> = HashSet::with_capacity(resolved.len());
    resolved.retain(|item| seen_ids.insert(item.end_turn_id));
    resolved
}

fn owner_boundary_index(
    sorted: &[ResolvedBoundary<'_>],
    global_turn: usize,
) -> Option<usize> {
    sorted.iter().position(|item| item.end_turn >= global_turn)
}

/// Applies durable section-fold boundaries onto an already-built `Projection`,
/// hiding interior rows of collapsed sections and remapping all display-row
/// indices without inventing synthetic `ChatLine` variants.
pub(in crate::feed) fn apply_section_folds(
    projection: &mut Projection,
    history_rows: &[ChatLine],
    window_first_turn: usize,
    boundaries: &[FoldBoundary],
    expanded_ids: Option<&HashSet<String>>,
) -> SectionFoldLayout {
    if boundaries.is_empty() || history_rows.is_empty() {
        return SectionFoldLayout::default();
    }

    let mut source_turns: Vec<Option<usize>> =
        Vec::with_capacity(history_rows.len());
    let mut id_to_turn: HashMap<String, usize> = HashMap::new();
    let mut turn_previews: HashMap<usize, String> = HashMap::new();
    let mut next_turn = window_first_turn;
    let mut current_turn: Option<usize> = None;
    for line in history_rows {
        if let ChatLine::User { text, .. } = line {
            let turn = next_turn;
            next_turn = next_turn.saturating_add(1);
            current_turn = Some(turn);
            id_to_turn.insert(stable_user_turn_id(line, turn), turn);
            turn_previews.insert(turn, compact_preview(text));
        }
        source_turns.push(current_turn);
    }

    let sorted = resolve_sorted_boundaries(boundaries, &id_to_turn);
    if sorted.is_empty() {
        return SectionFoldLayout::default();
    }

    let mut section_turn_counts: Vec<usize> = Vec::with_capacity(sorted.len());
    let mut prev_end: Option<usize> = None;
    for item in &sorted {
        let start = prev_end.map_or(0, |prev| prev.saturating_add(1));
        let count = item.end_turn.saturating_sub(start).saturating_add(1);
        section_turn_counts.push(count);
        prev_end = Some(item.end_turn);
    }

    let mut visible_turn_sets: HashMap<usize, HashSet<usize>> = HashMap::new();
    let mut section_previews: HashMap<usize, String> = HashMap::new();
    for &source_ix in &projection.source_rows {
        if let Some(Some(turn)) = source_turns.get(source_ix)
            && let Some(b_idx) = owner_boundary_index(&sorted, *turn)
        {
            visible_turn_sets.entry(b_idx).or_default().insert(*turn);
            section_previews.entry(b_idx).or_insert_with(|| {
                turn_previews.get(turn).cloned().unwrap_or_default()
            });
        }
    }

    let mut new_source_rows: Vec<usize> =
        Vec::with_capacity(projection.source_rows.len());
    let mut row_turns: Vec<Option<usize>> =
        Vec::with_capacity(projection.source_rows.len());
    let mut old_to_new: HashMap<usize, usize> =
        HashMap::with_capacity(projection.source_rows.len());
    let mut first_row_for_boundary: HashMap<usize, usize> = HashMap::new();
    let mut collapsed_hidden: Vec<(usize, usize)> = Vec::new();
    let mut bars: HashMap<usize, SectionBar> = HashMap::new();

    for (old_row, &source_ix) in projection.source_rows.iter().enumerate() {
        let turn = source_turns.get(source_ix).copied().flatten();
        let owner = turn.and_then(|value| owner_boundary_index(&sorted, value));
        let Some(b_idx) = owner else {
            let new_row = new_source_rows.len();
            new_source_rows.push(source_ix);
            row_turns.push(turn);
            old_to_new.insert(old_row, new_row);
            continue;
        };
        let boundary = &sorted[b_idx];
        let is_expanded =
            expanded_ids.is_some_and(|set| set.contains(boundary.end_turn_id));
        if let Some(&anchor_row) = first_row_for_boundary.get(&b_idx) {
            if is_expanded {
                let new_row = new_source_rows.len();
                new_source_rows.push(source_ix);
                row_turns.push(turn);
                old_to_new.insert(old_row, new_row);
            } else {
                collapsed_hidden.push((source_ix, anchor_row));
            }
        } else {
            let new_row = new_source_rows.len();
            first_row_for_boundary.insert(b_idx, new_row);
            new_source_rows.push(source_ix);
            row_turns.push(turn);
            old_to_new.insert(old_row, new_row);
            let visible_count =
                visible_turn_sets.get(&b_idx).map_or(0, HashSet::len);
            let turn_count = section_turn_counts[b_idx].max(visible_count);
            bars.insert(
                new_row,
                SectionBar {
                    end_turn_id: boundary.end_turn_id.to_owned(),
                    turn_count,
                    preview: section_previews
                        .get(&b_idx)
                        .cloned()
                        .unwrap_or_default(),
                    expanded: is_expanded,
                },
            );
        }
    }

    if bars.is_empty() {
        return SectionFoldLayout::default();
    }

    let old_source_rows =
        std::mem::replace(&mut projection.source_rows, new_source_rows);
    let old_folds = std::mem::take(&mut projection.folds);
    projection.folds = old_folds
        .into_iter()
        .filter_map(|(old_row, fold)| {
            old_to_new.get(&old_row).map(|&new_row| (new_row, fold))
        })
        .collect();
    let old_fold_meta = std::mem::take(&mut projection.fold_meta);
    projection.fold_meta = old_fold_meta
        .into_iter()
        .filter_map(|(old_row, meta)| {
            old_to_new.get(&old_row).map(|&new_row| (new_row, meta))
        })
        .collect();
    projection.questions_with_steps =
        std::mem::take(&mut projection.questions_with_steps)
            .into_iter()
            .filter_map(|row| old_to_new.get(&row).copied())
            .collect();
    let old_ack = std::mem::take(&mut projection.ack_rows);
    projection.ack_rows = old_ack
        .into_iter()
        .filter_map(|old_row| old_to_new.get(&old_row).copied())
        .collect();
    let old_process = std::mem::take(&mut projection.process_rows);
    projection.process_rows = old_process
        .into_iter()
        .filter_map(|old_row| old_to_new.get(&old_row).copied())
        .collect();
    projection.streaming = projection
        .streaming
        .and_then(|old_row| old_to_new.get(&old_row).copied());

    let old_hidden = std::mem::take(&mut projection.hidden);
    for (src, old_anchor) in old_hidden {
        if let Some(&new_anchor) = old_to_new.get(&old_anchor) {
            projection.hidden.insert(src, new_anchor);
        } else if let Some(&anchor_src) = old_source_rows.get(old_anchor)
            && let Some(Some(turn)) = source_turns.get(anchor_src)
            && let Some(b_idx) = owner_boundary_index(&sorted, *turn)
            && let Some(&section_anchor) = first_row_for_boundary.get(&b_idx)
        {
            projection.hidden.insert(src, section_anchor);
        }
    }
    for (src, anchor_row) in collapsed_hidden {
        projection.hidden.insert(src, anchor_row);
    }

    SectionFoldLayout { bars, row_turns }
}

/// Resolves the owning boundary `end_turn_id` for a source message ID or global
/// turn index so search-anchor jumps can auto-expand collapsed sections.
#[must_use]
pub(in crate::feed) fn boundary_for_turn_or_message(
    history_rows: &[ChatLine],
    window_first_turn: usize,
    boundaries: &[FoldBoundary],
    target_turn: Option<usize>,
    target_message_id: Option<&str>,
) -> Option<String> {
    if boundaries.is_empty() {
        return None;
    }
    let mut id_to_turn: HashMap<String, usize> = HashMap::new();
    let mut found_turn = target_turn;
    let mut next_turn = window_first_turn;
    let mut current_turn: Option<usize> = None;
    for line in history_rows {
        if matches!(line, ChatLine::User { .. }) {
            let turn = next_turn;
            next_turn = next_turn.saturating_add(1);
            current_turn = Some(turn);
            id_to_turn.insert(stable_user_turn_id(line, turn), turn);
        }
        if let Some(needle) = target_message_id {
            let matches_id = match line {
                ChatLine::User {
                    message_id: Some(id),
                    ..
                }
                | ChatLine::Assistant {
                    message_id: Some(id),
                    ..
                } => id == needle,
                _ => false,
            };
            if matches_id && let Some(turn) = current_turn {
                found_turn = Some(turn);
            }
        }
    }
    let turn = found_turn?;
    let sorted = resolve_sorted_boundaries(boundaries, &id_to_turn);
    owner_boundary_index(&sorted, turn)
        .map(|idx| sorted[idx].end_turn_id.to_owned())
}

pub(in crate::feed) fn render_section_bar(
    row_id: u64,
    bar: &SectionBar,
    labels: &FoldSectionLabels,
    resolved: ResolvedTheme,
    cx: &Context<'_, ChatFeed>,
) -> AnyElement {
    let action_label = if bar.expanded {
        labels.collapse.as_str()
    } else {
        labels.expand.as_str()
    };
    let summary = format!("{action_label} ({})", bar.turn_count);
    let accessible = if bar.preview.is_empty() {
        summary.clone()
    } else {
        format!("{summary} \u{00b7} {}", bar.preview)
    };
    let boundary_id = bar.end_turn_id.clone();
    let selector_id = if bar.expanded {
        "chat-section-fold-bar-expanded"
    } else {
        "chat-section-fold-bar-collapsed"
    };
    let bar_button =
        theme::interactive(("section-fold-bar", row_id), accessible, &resolved)
            .debug_selector(move || selector_id.to_owned())
            .w_full()
            .px(resolved.space(12.))
            .py(px(6.))
            .rounded(resolved.radius_control())
            .border_1()
            .border_color(resolved.hairline())
            .bg(resolved.output_soft().opacity(0.45))
            .flex()
            .items_center()
            .gap(resolved.space(8.))
            .cursor_pointer()
            .hover(|style| style.bg(resolved.output_soft()))
            .child(div().flex_none().text_color(resolved.muted()).child(
                if bar.expanded {
                    theme::icons::chevron_down().size(px(12.))
                } else {
                    theme::icons::chevron_right().size(px(12.))
                },
            ))
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(resolved.muted())
                    .child(summary),
            )
            .when(!bar.preview.is_empty() && !bar.expanded, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_xs()
                        .text_color(resolved.muted().opacity(0.8))
                        .child(SharedString::from(format!(
                            "\u{00b7} {}",
                            bar.preview
                        ))),
                )
            })
            .on_click(cx.listener(move |feed, _, _, cx| {
                feed.toggle_fold_section(&boundary_id, cx);
            }));

    div()
        .w_full()
        .py(px(2.))
        .child(bar_button)
        .into_any_element()
}

pub(in crate::feed) fn render_pending_fold_banner(
    labels: &FoldSectionLabels,
    resolved: ResolvedTheme,
) -> AnyElement {
    div()
        .flex_none()
        .w_full()
        .flex()
        .justify_center()
        .px(resolved.space(32.))
        .py(px(4.))
        .child(
            div()
                .debug_selector(|| "chat-section-fold-pending".to_owned())
                .px(resolved.space(10.))
                .py(px(3.))
                .rounded(resolved.radius_pill())
                .border_1()
                .border_color(resolved.hairline())
                .bg(resolved.output_soft().opacity(0.55))
                .text_xs()
                .text_color(resolved.muted())
                .child(SharedString::from(labels.pending.clone())),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use flowy_agent::{ChatLine, FoldBoundary};

    use super::{apply_section_folds, boundary_for_turn_or_message};
    use crate::history::Projection;

    fn user_line(id: &str, text: &str) -> ChatLine {
        ChatLine::User {
            text: text.to_owned(),
            message_id: Some(id.to_owned()),
            submission: None,
        }
    }

    fn assistant_line(id: &str, text: &str) -> ChatLine {
        ChatLine::Assistant {
            text: text.to_owned(),
            message_id: Some(id.to_owned()),
        }
    }

    fn boundary(id: &str, idx: usize) -> FoldBoundary {
        FoldBoundary {
            end_turn_id: id.to_owned(),
            end_turn_index: idx,
            created_at_ms: 1,
        }
    }

    #[test]
    fn empty_boundaries_leave_projection_unchanged() {
        let rows = vec![
            user_line("u0", "first"),
            assistant_line("a0", "reply0"),
            user_line("u1", "second"),
        ];
        let mut proj = Projection::build(&rows, None, true, None);
        let original = proj.source_rows.clone();
        let layout = apply_section_folds(&mut proj, &rows, 0, &[], None);
        assert_eq!(proj.source_rows, original);
        assert!(layout.bars.is_empty());
    }

    #[test]
    fn collapses_duplicate_and_out_of_order_boundaries_and_toggles_expand() {
        let rows = vec![
            user_line("u0", "topic alpha"),
            assistant_line("a0", "ans0"),
            user_line("u1", "alpha followup"),
            assistant_line("a1", "ans1"),
            user_line("u2", "topic beta"),
            assistant_line("a2", "ans2"),
            user_line("u3", "live tail"),
        ];
        let boundaries =
            vec![boundary("u2", 2), boundary("u1", 1), boundary("u1", 1)];

        let mut collapsed = Projection::build(&rows, None, true, None);
        let layout =
            apply_section_folds(&mut collapsed, &rows, 0, &boundaries, None);
        assert!(layout.bars.values().any(|bar| !bar.expanded));
        // 2 collapsed bars (u0..=u1 at src 0, u2 at src 4) + live tail (src 6).
        assert_eq!(collapsed.source_rows, vec![0, 4, 6]);
        assert_eq!(layout.row_turns, vec![Some(0), Some(2), Some(3)]);
        assert_eq!(layout.bars[&0].end_turn_id, "u1");
        assert_eq!(layout.bars[&0].turn_count, 2);
        assert!(!layout.bars[&0].expanded);
        assert_eq!(layout.bars[&1].end_turn_id, "u2");
        assert_eq!(layout.bars[&1].turn_count, 1);

        // Expand only the first section; second stays collapsed.
        let expanded_set = HashSet::from(["u1".to_owned()]);
        let mut expanded = Projection::build(&rows, None, true, None);
        let exp_layout = apply_section_folds(
            &mut expanded,
            &rows,
            0,
            &boundaries,
            Some(&expanded_set),
        );
        assert_eq!(expanded.source_rows, vec![0, 1, 2, 3, 4, 6]);
        assert!(exp_layout.bars[&0].expanded);
        assert!(!exp_layout.bars[&4].expanded);
        assert_eq!(
            boundary_for_turn_or_message(
                &rows,
                0,
                &boundaries,
                None,
                Some("a1")
            )
            .as_deref(),
            Some("u1")
        );
        assert_eq!(
            boundary_for_turn_or_message(
                &rows,
                0,
                &boundaries,
                None,
                Some("u3")
            ),
            None
        );
    }

    #[test]
    fn full_tail_fold_collapses_into_single_bar_and_handles_window_offset() {
        let rows = vec![
            user_line("u10", "windowed ten"),
            assistant_line("a10", "reply ten"),
            user_line("u11", "windowed eleven"),
            assistant_line("a11", "reply eleven"),
        ];
        let boundaries = vec![boundary("u11", 11)];
        let mut proj = Projection::build(&rows, None, true, None);
        let layout =
            apply_section_folds(&mut proj, &rows, 10, &boundaries, None);
        assert_eq!(proj.source_rows, vec![0]);
        assert_eq!(layout.row_turns, vec![Some(10)]);
        assert_eq!(layout.bars[&0].turn_count, 12);
    }
}
