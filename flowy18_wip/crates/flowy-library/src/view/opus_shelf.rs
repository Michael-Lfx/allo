//! Opus shelf above the conversation-artifact filters.
//!
//! The rows come from the creation catalog. A missing folder stays visible.
//! Works hidden from the library stay in the catalog so creation can keep
//! producing them.

use flowy_creation::{OpusAvailability, OpusKind, OpusLibraryEntry};
use flowy_ui::{self as theme, Clickable, Disableable};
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
        let listed: Vec<&OpusLibraryEntry> = self
            .opuses
            .iter()
            .filter(|row| row.library_listed)
            .collect();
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
        if listed.is_empty() {
            column = column.child(
                div()
                    .text_sm()
                    .text_color(t.muted())
                    .child(self.t("library.opus.empty")),
            );
        }
        for row in listed {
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
        let missing = row.availability == OpusAvailability::MissingFolder;
        let meta = if missing {
            self.t("library.opus.missing")
        } else {
            format!(
                "{} · {}",
                self.t(kind_key(row.kind)),
                self.i18n.tf("library.opus.chars", &[("n", &count)])
            )
        };
        let produce_id = row.opus_id.clone();
        let continue_id = row.opus_id.clone();
        let delete_id = row.opus_id.clone();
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
                            .text_size(t.caption_size())
                            .text_color(if missing {
                                t.status_attention()
                            } else {
                                t.muted()
                            })
                            .child(meta),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        theme::Button::new(
                            SharedString::from(format!(
                                "library-opus-produce-{}",
                                row.opus_id
                            )),
                            self.t("library.opus.produce"),
                        )
                        .size(theme::ControlSize::Small)
                        .variant(theme::ControlVariant::Primary)
                        .disabled(missing)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(LibraryEvent::ProduceOpusRequested(
                                    produce_id.clone(),
                                ));
                            },
                        )),
                    )
                    .child(
                        theme::Button::new(
                            SharedString::from(format!(
                                "library-opus-{}",
                                row.opus_id
                            )),
                            self.t("library.opus.continue"),
                        )
                        .size(theme::ControlSize::Small)
                        .disabled(missing)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(LibraryEvent::ContinueOpusRequested(
                                    continue_id.clone(),
                                ));
                            },
                        )),
                    )
                    .child(
                        theme::Button::new(
                            SharedString::from(format!(
                                "library-opus-delete-{}",
                                row.opus_id
                            )),
                            self.t("library.opus.delete"),
                        )
                        .size(theme::ControlSize::Small)
                        .variant(theme::ControlVariant::Ghost)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(LibraryEvent::DeleteOpusRequested(
                                    delete_id.clone(),
                                ));
                            },
                        )),
                    ),
            )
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
