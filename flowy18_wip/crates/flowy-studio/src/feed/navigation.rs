//! Feed row navigation, focus targeting (artifacts, verification reports, and
//! quoted-message jump targets), and `1.2s` warm-ink highlight pulse honoring
//! `MotionPolicy::Reduced`.

use flowy_agent::{ChatHistoryAnchor, ChatLine};
use flowy_ui as theme;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, div, prelude::*, px,
};

use super::{ChatFeed, sanitize_user_facing_bubble};
use crate::quote::{
    clean_user_message_body, strip_leading_skill_commands,
    summarize_attachments,
};

fn normalize_quote_match_text(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('\u{2026}').trim();
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl ChatFeed {
    pub(crate) fn focus_artifact(
        &mut self,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(source) = self.history.rows.iter().position(|line| {
            matches!(line, ChatLine::Artifact { artifact_id: id } if id == artifact_id)
        }) else {
            return false;
        };
        let Some(row) = self
            .projection
            .source_rows
            .iter()
            .position(|&row| row == source)
        else {
            return false;
        };
        let Some(&row_id) = self.row_ids.get(row) else {
            return false;
        };
        self.list.scroll_to(gpui::ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        });
        self.pending_row_focus = Some(row_id);
        cx.notify();
        true
    }

    pub fn focus_verification_row(
        &mut self,
        report_id: &str,
        artifact_path: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.focus_verification_row_inner(report_id, artifact_path, true, cx)
    }

    pub(crate) fn focus_loaded_verification_row(
        &mut self,
        report_id: &str,
        artifact_path: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.focus_verification_row_inner(report_id, artifact_path, false, cx)
    }

    fn focus_verification_row_inner(
        &mut self,
        report_id: &str,
        artifact_path: &str,
        allow_remote: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let trimmed_id = report_id.trim();
        let trimmed_path = artifact_path.trim();
        let row = if trimmed_id.is_empty() {
            None
        } else {
            self.lines.iter().rposition(|line| {
                matches!(line, ChatLine::Verification { report_id: id, .. } if id.trim() == trimmed_id)
            })
        }
        .or_else(|| {
            if trimmed_path.is_empty() {
                return None;
            }
            let target = crate::ports::canonical_path_key(trimmed_path);
            if target.is_empty() {
                return None;
            }
            self.lines.iter().rposition(|line| {
                matches!(
                    line,
                    ChatLine::Verification { artifact_path: p, .. }
                        if !p.trim().is_empty()
                            && crate::ports::canonical_path_key(p) == target
                )
            })
        });
        let Some(row) = row else {
            if allow_remote && self.is_windowed() {
                cx.emit(super::HistoryPageRequest::LocateVerification {
                    report_id: trimmed_id.to_owned(),
                    artifact_path: trimmed_path.to_owned(),
                });
            } else if !allow_remote {
                cx.emit(super::FeedNotice("notice.quote_target_missing"));
            }
            return false;
        };
        let Some(&row_id) = self.row_ids.get(row) else {
            return false;
        };
        self.expanded_rows.insert(row_id);
        self.list.remeasure_items(row..row + 1);
        self.list.scroll_to(gpui::ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        });
        self.pending_row_focus = Some(row_id);
        cx.notify();
        true
    }

    /// Scrolls to and highlights a quoted message row by exact `message_id`.
    /// When an explicit non-empty `source_message_id` is provided and missing,
    /// fails honestly without guessing by identical text. Legacy quotes without
    /// a `source_message_id` still fall back to normalized excerpt matching.
    pub(crate) fn focus_quoted_message(
        &mut self,
        origin_row_id: Option<u64>,
        source_message_id: Option<&str>,
        excerpt_fallback: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let explicit_id =
            source_message_id.map(str::trim).filter(|id| !id.is_empty());
        let return_anchor = self.build_quote_return_anchor(origin_row_id);
        let target_row = if let Some(target_id) = explicit_id {
            self.find_message_row_by_id(target_id)
        } else {
            self.find_row_by_quote_excerpt(origin_row_id, excerpt_fallback)
        };
        let Some(row) = target_row else {
            if let Some(target_id) = explicit_id {
                if self.is_windowed() {
                    cx.emit(super::HistoryPageRequest::LocateQuote {
                        source_message_id: target_id.to_owned(),
                        return_anchor: Some(return_anchor),
                    });
                } else {
                    cx.emit(super::FeedNotice("notice.quote_target_missing"));
                }
            }
            return false;
        };
        self.apply_quote_jump_to_row(row, Some(return_anchor), cx)
    }

    /// Captures the current reading position as a return anchor before an
    /// in-session search jump so the user can return cleanly.
    #[must_use]
    pub(crate) fn capture_current_return_anchor(
        &self,
    ) -> Option<super::reading_anchor::QuoteReturnAnchor> {
        (!self.lines.is_empty()).then(|| self.build_quote_return_anchor(None))
    }

    /// Expands any collapsed section owning `anchor` and scrolls to the target
    /// row, requesting an `Around` window when a message ID lies off-page, and
    /// optionally recording a return anchor when jumping within the active
    /// Router chat.
    pub(crate) fn focus_message_anchor(
        &mut self,
        anchor: &ChatHistoryAnchor,
        return_anchor: Option<super::reading_anchor::QuoteReturnAnchor>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        match anchor {
            ChatHistoryAnchor::Message { id, .. } => {
                let target_id = id.trim();
                if target_id.is_empty() {
                    return false;
                }
                let owning_boundary =
                    super::section_fold::boundary_for_turn_or_message(
                        &self.history.rows,
                        self.window_first_turn,
                        self.active_fold_boundaries(),
                        None,
                        Some(target_id),
                    );
                if let Some(boundary_id) = owning_boundary {
                    self.expand_fold_section_for(&boundary_id, cx);
                }
                if let Some(row) = self.find_message_row_by_id(target_id) {
                    return self.apply_quote_jump_to_row(
                        row,
                        return_anchor,
                        cx,
                    );
                }
                if self.is_windowed() {
                    cx.emit(super::HistoryPageRequest::LocateQuote {
                        source_message_id: target_id.to_owned(),
                        return_anchor,
                    });
                    return true;
                }
                cx.emit(super::FeedNotice("notice.quote_target_missing"));
                false
            }
            ChatHistoryAnchor::TurnIndex(turn) => {
                let owning_boundary =
                    super::section_fold::boundary_for_turn_or_message(
                        &self.history.rows,
                        self.window_first_turn,
                        self.active_fold_boundaries(),
                        Some(*turn),
                        None,
                    );
                if let Some(boundary_id) = owning_boundary {
                    self.expand_fold_section_for(&boundary_id, cx);
                }
                let target_row = (0..self.lines.len())
                    .find(|&ix| self.global_turn_for_row(ix) == Some(*turn));
                let Some(row) = target_row else {
                    if self.is_windowed() {
                        cx.emit(super::HistoryPageRequest::LocateTurn {
                            turn_index: *turn,
                            return_anchor,
                        });
                        return true;
                    }
                    cx.emit(super::FeedNotice("notice.quote_target_missing"));
                    return false;
                };
                self.apply_quote_jump_to_row(row, return_anchor, cx)
            }
            ChatHistoryAnchor::Artifact(id) => self.focus_artifact(id, cx),
            ChatHistoryAnchor::Verification {
                report_id,
                artifact_path,
            } => self.focus_verification_row(report_id, artifact_path, cx),
        }
    }

    pub(crate) fn focus_loaded_turn(
        &mut self,
        turn: usize,
        return_anchor: Option<super::reading_anchor::QuoteReturnAnchor>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let owning_boundary = super::section_fold::boundary_for_turn_or_message(
            &self.history.rows,
            self.window_first_turn,
            self.active_fold_boundaries(),
            Some(turn),
            None,
        );
        if let Some(boundary_id) = owning_boundary {
            self.expand_fold_section_for(&boundary_id, cx);
        }
        let Some(row) = (0..self.lines.len())
            .find(|&ix| self.global_turn_for_row(ix) == Some(turn))
        else {
            cx.emit(super::FeedNotice("notice.quote_target_missing"));
            return false;
        };
        self.apply_quote_jump_to_row(row, return_anchor, cx)
    }

    pub(crate) fn focus_loaded_quote_target(
        &mut self,
        target_id: &str,
        return_anchor: Option<super::reading_anchor::QuoteReturnAnchor>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let trimmed = target_id.trim();
        let owning_boundary = super::section_fold::boundary_for_turn_or_message(
            &self.history.rows,
            self.window_first_turn,
            self.active_fold_boundaries(),
            None,
            Some(trimmed),
        );
        if let Some(boundary_id) = owning_boundary {
            self.expand_fold_section_for(&boundary_id, cx);
        }
        let Some(row) = self.find_message_row_by_id(trimmed) else {
            cx.emit(super::FeedNotice("notice.quote_target_missing"));
            return false;
        };
        self.apply_quote_jump_to_row(row, return_anchor, cx)
    }

    fn find_message_row_by_id(&self, target_id: &str) -> Option<usize> {
        self.lines.iter().rposition(|line| match line {
            ChatLine::User {
                message_id: Some(id),
                ..
            }
            | ChatLine::Assistant {
                message_id: Some(id),
                ..
            } => id == target_id,
            _ => false,
        })
    }

    fn build_quote_return_anchor(
        &self,
        origin_row_id: Option<u64>,
    ) -> super::reading_anchor::QuoteReturnAnchor {
        let prev_top = self.list.logical_scroll_top();
        let fallback_ix = origin_row_id
            .and_then(|oid| {
                self.row_ids.iter().position(|&candidate| candidate == oid)
            })
            .unwrap_or_else(|| {
                prev_top.item_ix.min(self.lines.len().saturating_sub(1))
            });
        let anchor_ix = if prev_top.item_ix < self.lines.len() {
            prev_top.item_ix
        } else {
            fallback_ix
        };
        let (row_kind, message_id, content_fingerprint) = match self
            .lines
            .get(anchor_ix)
        {
            Some(line) => {
                if let Some((kind, id)) =
                    super::reading_anchor::line_stable_key(line)
                {
                    (Some(kind), Some(id.to_owned()), None)
                } else {
                    (
                        None,
                        None,
                        Some(super::reading_anchor::line_content_fingerprint(
                            line,
                        )),
                    )
                }
            }
            None => (None, None, None),
        };
        super::reading_anchor::QuoteReturnAnchor {
            row_kind,
            message_id,
            turn_index: self.global_turn_for_row(anchor_ix),
            row_id: self.row_ids.get(anchor_ix).copied(),
            content_fingerprint,
            offset_px: f32::from(prev_top.offset_in_item).max(0.0),
        }
    }

    fn apply_quote_jump_to_row(
        &mut self,
        row: usize,
        return_anchor: Option<super::reading_anchor::QuoteReturnAnchor>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(&row_id) = self.row_ids.get(row) else {
            return false;
        };
        let target_offset = gpui::ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        };
        self.list.scroll_to(target_offset);
        self.last_seen_scroll_top = Some(target_offset);
        let anchor_turn = self.global_turn_for_row(row);
        {
            let lines_ref = &self.lines;
            let row_ids_ref = &self.row_ids;
            let st =
                self.reading_states.entry(self.session.clone()).or_default();
            // Any explicit jump owns the return capsule: `Some` records the
            // new origin and `None` (cross-view / external jump) clears any
            // stale capsule left by an unrelated earlier jump.
            st.quote_return = return_anchor;
            st.follow_bottom = false;
            super::reading_anchor::capture_visible_anchor(
                st,
                target_offset,
                lines_ref,
                row_ids_ref,
                anchor_turn,
            );
        }
        self.pending_row_focus = Some(row_id);
        self.quote_highlight_epoch = self.quote_highlight_epoch.wrapping_add(1);
        let epoch = self.quote_highlight_epoch;
        self.highlighted_quote_row = Some((row_id, epoch));
        self.list.remeasure_items(row..row + 1);
        self.quote_highlight_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |feed, cx| {
                if feed.highlighted_quote_row == Some((row_id, epoch)) {
                    feed.highlighted_quote_row = None;
                    feed.quote_highlight_task = None;
                    if let Some(row) =
                        feed.row_ids.iter().position(|&id| id == row_id)
                    {
                        feed.list.remeasure_items(row..row + 1);
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
        true
    }

    fn find_row_by_quote_excerpt(
        &self,
        origin_row_id: Option<u64>,
        excerpt_fallback: &str,
    ) -> Option<usize> {
        let needle = normalize_quote_match_text(excerpt_fallback);
        if needle.is_empty() {
            return None;
        }
        let origin_idx = origin_row_id.and_then(|oid| {
            self.row_ids.iter().position(|&candidate| candidate == oid)
        });
        let matches_line = |line: &ChatLine| -> bool {
            match line {
                ChatLine::User {
                    text, submission, ..
                } => {
                    let body = strip_leading_skill_commands(
                        &clean_user_message_body(text, submission.as_deref()),
                    );
                    let normalized = normalize_quote_match_text(&body);
                    if !normalized.is_empty() && normalized.contains(&needle) {
                        return true;
                    }
                    submission.as_deref().is_some_and(|sub| {
                        summarize_attachments(&sub.attachments, &self.i18n)
                            .is_some_and(|summary| {
                                normalize_quote_match_text(&summary)
                                    .contains(&needle)
                            })
                    })
                }
                ChatLine::Assistant { text, .. } => {
                    let clean =
                        sanitize_user_facing_bubble(text, &|k| self.t(k));
                    normalize_quote_match_text(&clean).contains(&needle)
                        || normalize_quote_match_text(text).contains(&needle)
                }
                _ => false,
            }
        };

        let upper = origin_idx.unwrap_or(self.lines.len());
        if let Some(found) =
            (0..upper).rev().find(|&idx| matches_line(&self.lines[idx]))
        {
            return Some(found);
        }
        if let Some(origin) = origin_idx {
            return ((origin + 1)..self.lines.len())
                .rev()
                .find(|&idx| matches_line(&self.lines[idx]));
        }
        None
    }

    #[must_use]
    pub(in crate::feed) fn is_quote_highlighted(
        &self,
        row_id: u64,
    ) -> Option<u64> {
        self.highlighted_quote_row
            .and_then(|(id, epoch)| (id == row_id).then_some(epoch))
    }

    #[must_use]
    pub(in crate::feed) fn effective_motion_policy(
        &self,
        cx: &gpui::App,
    ) -> theme::MotionPolicy {
        if cx.reduce_motion() {
            theme::MotionPolicy::Reduced
        } else {
            self.theme.motion_policy()
        }
    }

    /// Wraps a message bubble with a `1.2s` warm-ink highlight ring while it is
    /// the active quote-jump target. Renders a crisp static ring with zero
    /// animation frames under [`theme::MotionPolicy::Reduced`].
    #[must_use]
    pub(in crate::feed) fn wrap_quote_highlight(
        &self,
        row_id: u64,
        bubble: Div,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(epoch) = self.is_quote_highlighted(row_id) else {
            return bubble.into_any_element();
        };
        let focus_ring = self.theme.focus_ring();
        let ring = div()
            .debug_selector(|| "chat-quote-highlight-target".to_owned())
            .flex_shrink(1.)
            .min_w_0()
            .p(px(2.))
            .rounded(self.theme.modal_radius())
            .border_2()
            .border_color(focus_ring)
            .child(bubble);
        if self.effective_motion_policy(cx) == theme::MotionPolicy::Reduced {
            return ring.into_any_element();
        }
        ring.with_animation(
            ("chat-quote-highlight", epoch),
            Animation::new(crate::motion::COPY_FEEDBACK),
            move |el, delta| {
                let alpha = f32::mul_add(delta, -0.65, 1.0).clamp(0.35, 1.0);
                el.border_color(focus_ring.opacity(alpha))
            },
        )
        .into_any_element()
    }

    pub(crate) fn artifact_focus(
        &self,
        artifact_id: &str,
    ) -> Option<gpui::FocusHandle> {
        let row = self.lines.iter().position(|line| {
            matches!(line, ChatLine::Artifact { artifact_id: id } if id == artifact_id)
        })?;
        self.row_focus.get(self.row_ids.get(row)?).cloned()
    }
}
