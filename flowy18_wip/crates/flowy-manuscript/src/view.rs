//! Outline beside the shared multiline editor.
//!
//! Reveric's chapter page puts the outline next to the source and keeps chat
//! in a separate column. Here the chat column is absent: the host opens the
//! bound project session when the user wants to talk about the work.

use gpui::{
    ClickEvent, Context, Entity, IntoElement, ParentElement, Render,
    SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_kit::base::input::{InputEvent, TextareaState};

use flowy_ui::{
    ResolvedTheme, button, editor_paddings, filter_chip, scroll_area,
    text_area_with_padding, ui_font,
};

use crate::document::{
    DiskNotice, ManuscriptBuffer, ReadKind, insert_speaker, matching_speakers,
    mention_query, outline, read_lines,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorMode {
    Read,
    Edit,
}

#[derive(Clone, Debug)]
pub struct ManuscriptLabels {
    pub reading: String,
    pub editing: String,
    pub outline: String,
    pub conflict: String,
    pub adopt: String,
    pub keep: String,
}

pub struct ManuscriptEditor {
    buffer: ManuscriptBuffer,
    editor: Entity<TextareaState>,
    mode: EditorMode,
    labels: ManuscriptLabels,
    theme: ResolvedTheme,
    speakers: Vec<String>,
    query: Option<String>,
    focus: Option<String>,
    compact: bool,
    _edits: Subscription,
}

impl std::fmt::Debug for ManuscriptEditor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ManuscriptEditor")
            .field("buffer", &self.buffer)
            .field("mode", &self.mode)
            .field("query", &self.query)
            .field("focus", &self.focus)
            .finish_non_exhaustive()
    }
}

impl ManuscriptEditor {
    pub fn new(
        text: String,
        speakers: Vec<String>,
        labels: ManuscriptLabels,
        theme: ResolvedTheme,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let buffer = ManuscriptBuffer::load(text);
        let initial = buffer.text().to_string();
        let editor = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_value(initial, window, cx);
            state
        });
        let edits = cx.subscribe(&editor, |this, editor, event, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            let (live, cursor) = {
                let editor = editor.read(cx);
                (editor.value().to_string(), editor.selected_range().end)
            };
            this.buffer.edit(&live);
            this.query =
                mention_query(this.buffer.text(), cursor).map(str::to_string);
            cx.notify();
        });
        Self {
            buffer,
            editor,
            mode: EditorMode::Read,
            labels,
            theme,
            speakers,
            query: None,
            focus: None,
            compact: false,
            _edits: edits,
        }
    }

    pub const fn set_compact(&mut self, compact: bool) {
        self.compact = compact;
        if compact {
            self.mode = EditorMode::Edit;
        }
    }

    pub fn set_mode(&mut self, mode: EditorMode, cx: &mut Context<'_, Self>) {
        self.mode = mode;
        cx.notify();
    }

    pub const fn set_theme(&mut self, theme: ResolvedTheme) {
        self.theme = theme;
    }

    pub fn set_labels(&mut self, labels: ManuscriptLabels) {
        self.labels = labels;
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.buffer.is_dirty()
    }

    /// Replaces the buffer while keeping `base_hash` on the text last loaded.
    pub fn restore_unsent(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.buffer.edit(text);
        self.query = None;
        self.replace_editor(self.buffer.text().to_string(), window, cx);
        cx.notify();
    }

    pub fn apply_disk(
        &mut self,
        latest: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> DiskNotice {
        let notice = self.buffer.apply_disk(latest);
        if notice == DiskNotice::Reloaded {
            self.replace_editor(self.buffer.text().to_string(), window, cx);
        }
        cx.notify();
        notice
    }

    #[must_use]
    pub fn save_request(&self) -> crate::document::SaveRequest {
        self.buffer.save_request()
    }

    pub fn confirm_saved(&mut self, cx: &mut Context<'_, Self>) {
        self.buffer.confirm_saved();
        cx.notify();
    }

    fn replace_editor(
        &self,
        text: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.editor.update(cx, |editor, cx| {
            editor.set_value(text, window, cx);
        });
    }

    fn insert(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let cursor = self.editor.read(cx).selected_range().end;
        let Some(next) = insert_speaker(self.buffer.text(), cursor, name)
        else {
            return;
        };
        self.buffer.edit(&next);
        self.query = None;
        self.replace_editor(next, window, cx);
        cx.notify();
    }
}

impl Render for ManuscriptEditor {
    fn render(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let reading = self.mode == EditorMode::Read;
        let entries = outline(self.buffer.text());
        let query = self.query.clone();
        let matches = query.as_deref().map_or_else(Vec::new, |query| {
            matching_speakers(&self.speakers, query)
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        });
        let stamp = cx.entity_id();
        let mut column = div()
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .bg(theme.canvas())
            .font(ui_font())
            .text_color(theme.ink())
            .text_size(theme.body_size())
            .gap_2()
            .p_2();
        if !self.compact {
            column = column.child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        filter_chip(
                            SharedString::from(format!(
                                "manuscript-read-{stamp}"
                            )),
                            self.labels.reading.clone(),
                            reading,
                            &theme,
                        )
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.mode = EditorMode::Read;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        filter_chip(
                            SharedString::from(format!(
                                "manuscript-edit-{stamp}"
                            )),
                            self.labels.editing.clone(),
                            !reading,
                            &theme,
                        )
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.mode = EditorMode::Edit;
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        if self.buffer.shows_conflict() {
            column = column.child(self.conflict_banner(stamp, cx));
        }
        let mut body = div().flex().flex_1().gap_2().min_h_0();
        if !self.compact {
            body = body.child(self.outline_column(stamp, &entries, cx));
        }
        if reading {
            body = body.child(self.read_column(stamp));
        } else {
            body = body.child(self.edit_column(stamp, &matches, cx));
        }
        column.child(body)
    }
}

impl ManuscriptEditor {
    fn conflict_banner(
        &self,
        stamp: gpui::EntityId,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        div()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded(theme.radius_card())
            .bg(theme.soft())
            .border_1()
            .border_color(theme.danger())
            .child(SharedString::from(self.labels.conflict.clone()))
            .child(
                button(
                    SharedString::from(format!("manuscript-adopt-{stamp}")),
                    self.labels.adopt.clone(),
                    false,
                    &theme,
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        if let Some(latest) = this.buffer.adopt() {
                            this.query = None;
                            this.replace_editor(latest, window, cx);
                        }
                        cx.notify();
                    }),
                )
                .child(SharedString::from(self.labels.adopt.clone())),
            )
            .child(
                button(
                    SharedString::from(format!("manuscript-keep-{stamp}")),
                    self.labels.keep.clone(),
                    false,
                    &theme,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.buffer.keep_mine();
                        cx.notify();
                    }),
                )
                .child(SharedString::from(self.labels.keep.clone())),
            )
            .into_any_element()
    }

    fn outline_column(
        &self,
        stamp: gpui::EntityId,
        entries: &[crate::document::OutlineEntry],
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let mut column = scroll_area(
            SharedString::from(format!("manuscript-outline-{stamp}")),
            &theme,
        )
        .flex()
        .flex_col()
        .w(px(220.))
        .h_full()
        .gap_1()
        .child(SharedString::from(self.labels.outline.clone()));
        for entry in entries {
            let label = entry.title.clone();
            let anchor = entry.anchor.clone().unwrap_or_else(|| label.clone());
            column = column.child(
                button(
                    SharedString::from(format!("outline-{stamp}-{anchor}")),
                    label.clone(),
                    false,
                    &theme,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.focus = Some(anchor.clone());
                        cx.notify();
                    }),
                )
                .child(SharedString::from(label)),
            );
        }
        column.into_any_element()
    }

    fn read_column(&self, stamp: gpui::EntityId) -> gpui::AnyElement {
        let lines = read_lines(self.buffer.text(), self.focus.as_deref());
        let mut column = scroll_area(
            SharedString::from(format!("manuscript-read-body-{stamp}")),
            &self.theme,
        )
        .flex()
        .flex_col()
        .flex_1()
        .h_full()
        .min_h_0()
        .gap_1();
        for line in lines {
            let color = match line.kind {
                ReadKind::Heading | ReadKind::Cue => self.theme.ink(),
                ReadKind::Directive | ReadKind::Action => self.theme.muted(),
            };
            column = column.child(
                div().text_color(color).child(SharedString::from(line.text)),
            );
        }
        column.into_any_element()
    }

    fn edit_column(
        &self,
        stamp: gpui::EntityId,
        matches: &[String],
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let theme = self.theme;
        let mut area = div().flex_1().min_h_0();
        if !self.compact {
            area = area.min_h(px(280.));
        }
        let mut column = div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_h_0()
            .gap_1()
            .child(area.child(text_area_with_padding(
                SharedString::from(format!("manuscript-source-{stamp}")),
                &self.editor,
                &theme,
                editor_paddings(),
            )));
        for name in matches {
            let label = name.clone();
            let inserted = label.clone();
            column = column.child(
                button(
                    SharedString::from(format!("mention-{stamp}-{label}")),
                    label.clone(),
                    false,
                    &theme,
                    cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.insert(&inserted, window, cx);
                    }),
                )
                .child(SharedString::from(label)),
            );
        }
        column.into_any_element()
    }
}
