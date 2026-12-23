//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_manuscript::ManuscriptEditor;
use flowy_ui::prelude::*;
use flowy_ui::{Button, Notice, Text, TextRole};
use gpui::{
    ClickEvent, Context, Div, Entity, IntoElement, ParentElement, SharedString,
    Styled, div, px,
};

use super::StudioDesk;
use crate::model::{SnapshotCard, StudioAction};

impl StudioDesk {
    pub(super) fn script_step(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let mut column = v_flex().w_full().min_w_0().gap(px(16.));
        if self.snapshot.script.trim().is_empty()
            && self.snapshot.raw_script.trim().is_empty()
        {
            column = column.child(
                Notice::new("studio-no-script", self.labels.no_script.clone())
                    .bordered()
                    .theme(self.theme),
            );
        }
        if self.snapshot_kind.as_deref() == Some("script") {
            column = column.child(self.snapshot_list(
                &self.snapshot.script_snapshots,
                "script",
                cx,
            ));
        }
        let panes = super::chrome::pane_row()
            .w_full()
            .min_w_0()
            .gap(px(16.))
            .child(self.script_pane(
                self.labels.raw_script.clone(),
                "studio-raw-pane",
                self.raw_editor.as_ref(),
            ))
            .child(self.script_pane(
                self.labels.rewrite_script.clone(),
                "studio-script-pane",
                self.editor.as_ref(),
            ));
        column.child(panes).into_any_element()
    }

    pub(super) fn script_pane(
        &self,
        title: SharedString,
        id: &'static str,
        editor: Option<&Entity<ManuscriptEditor>>,
    ) -> Div {
        let mut pane = v_flex().flex_1().min_w_0().gap(px(8.)).child(
            Text::new(TextRole::Caption, title)
                .id(SharedString::from(id))
                .theme(self.theme),
        );
        if let Some(editor) = editor {
            pane = pane.child(
                div()
                    .w_full()
                    .h(px(420.))
                    .min_h(px(420.))
                    .max_h(px(420.))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .overflow_hidden()
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .child(editor.clone()),
            );
        }
        pane
    }

    pub(super) fn snapshot_toggle(
        &self,
        kind: &'static str,
        cx: &Context<'_, Self>,
    ) -> Button {
        Button::new(
            SharedString::from(format!("studio-snapshots-{kind}")),
            self.labels.snapshots.clone(),
        )
        .ghost()
        .theme(self.theme)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.snapshot_kind.as_deref() == Some(kind) {
                this.snapshot_kind = None;
            } else {
                this.snapshot_kind = Some(kind.into());
            }
            cx.notify();
        }))
    }

    pub(super) fn snapshot_list(
        &self,
        items: &[SnapshotCard],
        kind: &'static str,
        cx: &Context<'_, Self>,
    ) -> Div {
        let mut column =
            v_flex().w_full().gap(px(8.)).child(self.action_button(
                "studio-snapshot-save",
                self.labels.snapshot_save.clone(),
                false,
                cx,
                StudioAction::SaveSnapshot(kind.to_string()),
            ));
        if items.is_empty() {
            return column.child(
                Text::new(TextRole::Meta, self.labels.snapshot_empty.clone())
                    .id("studio-snapshot-empty")
                    .theme(self.theme),
            );
        }
        for item in items {
            let id = item.id.to_string();
            column = column.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Text::new(
                            TextRole::Body,
                            format!("{} · {}", item.count, item.summary),
                        )
                        .id(SharedString::from(format!("snap-{id}")))
                        .theme(self.theme)
                        .truncate(),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!(
                                "studio-snapshot-restore-{id}"
                            )),
                            self.labels.snapshot_restore.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::RestoreSnapshot(
                                    id.clone(),
                                ));
                            },
                        )),
                    ),
            );
        }
        column
    }
}
