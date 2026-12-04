//! Feed row navigation and focus targeting (artifacts, verification reports,
//! and future quoted-message jump targets).

use flowy_agent::ChatLine;
use gpui::{Context, px};

use super::ChatFeed;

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
