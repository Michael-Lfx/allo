//! Feed row navigation, focus targeting (artifacts, verification reports, and
//! quoted-message jump targets), and `1.2s` warm-ink highlight pulse honoring
//! `MotionPolicy::Reduced`.

use flowy_agent::ChatLine;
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
        let row = if report_id.is_empty() {
            None
        } else {
            self.lines.iter().rposition(|line| {
                matches!(line, ChatLine::Verification { report_id: id, .. } if id == report_id)
            })
        }
        .or_else(|| {
            let target = crate::ports::canonical_path_key(artifact_path);
            self.lines.iter().rposition(|line| {
                matches!(
                    line,
                    ChatLine::Verification { artifact_path: p, .. }
                        if crate::ports::canonical_path_key(p) == target
                )
            })
        });
        let Some(row) = row else {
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
        let target_row = if let Some(target_id) = explicit_id {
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
        } else {
            self.find_row_by_quote_excerpt(origin_row_id, excerpt_fallback)
        };
        let Some(row) = target_row else {
            if explicit_id.is_some() {
                cx.emit(super::FeedNotice("notice.quote_target_missing"));
            }
            return false;
        };
        let Some(&row_id) = self.row_ids.get(row) else {
            return false;
        };
        let prev_top = self.list.logical_scroll_top();
        let return_anchor = {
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
            let message_id = self
                .lines
                .get(anchor_ix)
                .and_then(super::reading_anchor::line_stable_message_id)
                .map(str::to_owned);
            let line_snapshot = message_id
                .is_none()
                .then(|| self.lines.get(anchor_ix).cloned())
                .flatten();
            super::reading_anchor::QuoteReturnAnchor {
                message_id,
                row_id: self.row_ids.get(anchor_ix).copied(),
                line_snapshot,
                offset_px: f32::from(prev_top.offset_in_item),
            }
        };
        self.list.scroll_to(gpui::ListOffset {
            item_ix: row,
            offset_in_item: px(0.),
        });
        {
            let lines_ref = &self.lines;
            let row_ids_ref = &self.row_ids;
            let st =
                self.reading_states.entry(self.session.clone()).or_default();
            st.quote_return = Some(return_anchor);
            st.follow_bottom = false;
            super::reading_anchor::capture_visible_anchor(
                st,
                gpui::ListOffset {
                    item_ix: row,
                    offset_in_item: px(0.),
                },
                lines_ref,
                row_ids_ref,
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
