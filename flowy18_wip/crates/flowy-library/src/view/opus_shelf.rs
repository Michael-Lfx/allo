//! Opus shelf above the conversation-artifact filters.
//!
//! The rows come from the creation catalog. A missing folder stays visible.

use flowy_creation::{OpusAvailability, OpusKind, OpusLibraryEntry};
use flowy_ui as theme;
use gpui::{
    Context, IntoElement, ParentElement, SharedString, div, prelude::*, px,
};

use super::{LibraryEvent, LibraryPanel};

impl LibraryPanel {
    #[must_use]
    pub fn opus_entries(&self) -> &[OpusLibraryEntry] {
        &self.opuses
    }

    pub fn set_opuses(
        &mut self,
        opuses: Vec<OpusLibraryEntry>,
        visible: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.opuses = opuses;
        self.show_opuses = visible;
        cx.notify();
    }

    pub(super) fn opus_shelf(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.show_opuses {
            return None;
        }
        let t = self.theme(cx);
        let mut column = div()
            .id("library-opus-shelf")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pb(px(16.))
            .aria_label(SharedString::from(self.t("a11y.library_opus_list")))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(t.library_ink())
                    .child(self.t("library.opus.heading")),
            );
        if self.opuses.is_empty() {
            column = column.child(
                div()
                    .text_sm()
                    .text_color(t.muted())
                    .child(self.t("library.opus.empty")),
            );
        }
        for row in &self.opuses {
            column = column.child(self.opus_row(row, t, cx));
        }
        Some(column.into_any_element())
    }

    fn opus_row(
        &self,
        row: &OpusLibraryEntry,
        t: theme::ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let count = row.char_count.to_string();
        let meta = if row.availability == OpusAvailability::MissingFolder {
            self.t("library.opus.missing")
        } else {
            format!(
                "{} · {}",
                self.t(kind_key(row.kind)),
                self.i18n.tf("library.opus.chars", &[("n", &count)])
            )
        };
        let opus_id = row.opus_id.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(t.hairline())
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .text_color(t.library_ink())
                            .child(row.title.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(
                                if row.availability
                                    == OpusAvailability::MissingFolder
                                {
                                    t.status_attention()
                                } else {
                                    t.muted()
                                },
                            )
                            .child(meta),
                    ),
            )
            .child(theme::button(
                SharedString::from(format!("library-opus-{}", row.opus_id)),
                self.t("library.opus.continue"),
                false,
                &t,
                cx.listener(move |_, _, _, cx| {
                    cx.emit(LibraryEvent::ContinueOpusRequested(
                        opus_id.clone(),
                    ));
                }),
            ))
            .into_any_element()
    }
}

const fn kind_key(kind: OpusKind) -> &'static str {
    match kind {
        OpusKind::Novel => "library.opus.kind.novel",
        OpusKind::Screenplay => "library.opus.kind.screenplay",
        OpusKind::Mixed => "library.opus.kind.mixed",
        OpusKind::Unspecified => "library.opus.kind.unspecified",
    }
}
