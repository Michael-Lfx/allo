//! Creation desk.
//!
//! The shelf and the open work share one page. Editing is the manuscript
//! (outline beside the source). A short film stays on this page and writes
//! the production book directly. Talking about the novel or the script still
//! happens in the bound project session: this page does not draw a second
//! transcript or a canvas.

mod film;

use std::path::{Path, PathBuf};
use std::time::Duration;

use flowy_creation::{
    ManuscriptPage, OpusAvailability, OpusKind, OpusLibraryEntry, SaveMode,
    TextSave, clear_draft, commit_text, content_hash, load_draft,
    manuscript_pages, shelf_window, write_draft,
};
use flowy_i18n::I18n;
use flowy_manuscript::{
    ManuscriptEditor, ManuscriptLabels, speakers_from_folder,
};
use flowy_media_gen::{
    ClipView, PlanPhase, StatusReport, TicketView, film_board,
};
use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, ObjectCard, PageColumn, ResolvedTheme, Text, TextRole,
    Title, TitleLevel, filter_chip, scroll_area,
};
use gpui::{
    AnyElement, ClickEvent, Context, EventEmitter, IntoElement, SharedString,
    Window, div, prelude::*, px,
};

const SHELF_WINDOW: usize = 40;

#[derive(Clone, Debug)]
pub(super) enum CreationEvent {
    Continue(String),
    Start,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pane {
    Manuscript,
    Production,
}

#[derive(Clone, Debug, Default)]
pub(super) struct DeskText {
    lead: String,
    empty_title: String,
    empty_body: String,
    start: String,
    open: String,
    talk: String,
    film: String,
    back: String,
    manuscript: String,
    production: String,
    save: String,
    discard: String,
    unsaved: String,
    saved: String,
    save_failed: String,
    no_pages: String,
    missing_open: String,
    phase_established: String,
    phase_setting: String,
    phase_storyboard: String,
    phase_generating: String,
    phase_review: String,
    phase_assemble: String,
    phase_delivered: String,
    phase_paused: String,
    phase_cancelled: String,
    editor_read: String,
    editor_edit: String,
    editor_outline: String,
    editor_conflict: String,
    editor_adopt: String,
    editor_keep: String,
    kind_novel: String,
    kind_screenplay: String,
    kind_mixed: String,
    kind_unspecified: String,
    missing: String,
    list_label: String,
    desk_label: String,
    pages_label: String,
}

struct Incoming {
    pages: Vec<ManuscriptPage>,
    reload: bool,
}

struct OpenWork {
    opus_id: String,
    folder: PathBuf,
    title: String,
    logline: String,
    kind: OpusKind,
    chars: u64,
    missing: bool,
    pages: Vec<ManuscriptPage>,
    page: usize,
    editor: Option<gpui::Entity<ManuscriptEditor>>,
    draft_path: Option<PathBuf>,
    glance: Option<StatusReport>,
    clips: Vec<ClipView>,
    ticket: Option<TicketView>,
    other_active: Option<String>,
    notice: String,
    notice_fault: bool,
    selected: Option<String>,
    pane: Pane,
}

pub(super) struct CreationDesk {
    entries: Vec<OpusLibraryEntry>,
    theme: ResolvedTheme,
    catalog: PathBuf,
    text: DeskText,
    i18n: Option<I18n>,
    open: Option<OpenWork>,
    watch: u64,
    save_failed: bool,
    saved: bool,
    incoming: Option<Incoming>,
    film_edit: film::FilmEdit,
}

impl EventEmitter<CreationEvent> for CreationDesk {}

impl CreationDesk {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
            theme: ResolvedTheme::default(),
            catalog: PathBuf::new(),
            text: DeskText::default(),
            i18n: None,
            open: None,
            watch: 0,
            save_failed: false,
            saved: false,
            incoming: None,
            film_edit: film::FilmEdit::new(),
        }
    }

    pub(super) fn needs_locale(&self, i18n: &I18n) -> bool {
        self.i18n
            .as_ref()
            .is_none_or(|current| current.locale() != i18n.locale())
    }

    pub(super) fn install(&mut self, i18n: I18n) {
        self.text = desk_text(&i18n);
        self.i18n = Some(i18n);
    }

    pub(super) fn show(
        &mut self,
        entries: Vec<OpusLibraryEntry>,
        theme: ResolvedTheme,
        catalog: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        self.entries = entries;
        self.theme = theme;
        self.catalog = catalog;
        self.refresh_open_card();
        self.apply_incoming(window, cx);
        self.sync_editor(cx);
        if self.open.is_some() {
            self.render_work(cx)
        } else {
            self.render_shelf(cx)
        }
    }

    fn refresh_open_card(&mut self) {
        let Some(open) = &mut self.open else {
            return;
        };
        let Some(fresh) = self
            .entries
            .iter()
            .find(|entry| entry.opus_id == open.opus_id)
        else {
            return;
        };
        open.title.clone_from(&fresh.title);
        open.logline.clone_from(&fresh.logline);
        open.kind = fresh.kind;
        open.chars = fresh.char_count;
    }

    fn sync_editor(&self, cx: &mut Context<'_, Self>) {
        let Some(editor) =
            self.open.as_ref().and_then(|open| open.editor.clone())
        else {
            return;
        };
        let labels = self.editor_labels();
        let theme = self.theme;
        editor.update(cx, |editor, _cx| {
            editor.set_labels(labels);
            editor.set_theme(theme);
        });
    }

    fn editor_labels(&self) -> ManuscriptLabels {
        ManuscriptLabels {
            reading: self.text.editor_read.clone(),
            editing: self.text.editor_edit.clone(),
            outline: self.text.editor_outline.clone(),
            conflict: self.text.editor_conflict.clone(),
            adopt: self.text.editor_adopt.clone(),
            keep: self.text.editor_keep.clone(),
        }
    }

    fn open_id(
        &mut self,
        opus_id: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .open
            .as_ref()
            .is_some_and(|open| open.opus_id == opus_id)
        {
            return;
        }
        if self.open.is_some() && !self.commit(window, cx) {
            cx.notify();
            return;
        }
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.opus_id == opus_id)
            .cloned()
        else {
            return;
        };
        let missing = entry.availability == OpusAvailability::MissingFolder;
        let folder = PathBuf::from(&entry.folder);
        let pages = if missing {
            Vec::new()
        } else {
            manuscript_pages(&folder)
        };
        self.film_edit.clear();
        self.open = Some(OpenWork {
            opus_id: entry.opus_id,
            folder,
            title: entry.title,
            logline: entry.logline,
            kind: entry.kind,
            chars: entry.char_count,
            missing,
            pages,
            page: 0,
            editor: None,
            draft_path: None,
            glance: None,
            clips: Vec::new(),
            ticket: None,
            other_active: None,
            notice: String::new(),
            notice_fault: false,
            selected: None,
            pane: Pane::Manuscript,
        });
        self.refresh_glance();
        self.saved = false;
        self.save_failed = false;
        if !missing {
            self.load_page(0, window, cx);
        }
        self.arm(cx);
        cx.notify();
    }

    fn close_work(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.commit(window, cx) {
            cx.notify();
            return;
        }
        self.watch = self.watch.wrapping_add(1);
        self.open = None;
        self.film_edit.clear();
        self.incoming = None;
        self.saved = false;
        self.save_failed = false;
        cx.notify();
    }

    fn select_page(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let current = self
            .open
            .as_ref()
            .is_some_and(|open| open.page == index && open.editor.is_some());
        if current {
            self.reload_clean(window, cx);
            cx.notify();
            return;
        }
        if !self.commit(window, cx) {
            cx.notify();
            return;
        }
        self.load_page(index, window, cx);
        cx.notify();
    }

    fn set_pane(&mut self, pane: Pane, cx: &mut Context<'_, Self>) {
        if pane == Pane::Production {
            self.refresh_glance();
        }
        if let Some(open) = &mut self.open {
            open.pane = pane;
        }
        cx.notify();
    }

    fn load_page(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(page) = open.pages.get(index).cloned() else {
            return;
        };
        let folder = open.folder.clone();
        let opus_id = open.opus_id.clone();
        let text =
            flowy_core::fs::read_to_string(&page.path).unwrap_or_default();
        let speakers = speakers_from_folder(&folder);
        let labels = self.editor_labels();
        let theme = self.theme;
        let draft_path = draft_file(&self.catalog, &opus_id, &page.relative);
        let editor = cx.new(|cx| {
            ManuscriptEditor::new(
                text.clone(),
                speakers,
                labels,
                theme,
                window,
                cx,
            )
        });
        if let Some(draft) = load_draft(&draft_path).ok().flatten()
            && draft.base_hash == content_hash(&text)
            && draft.text != text
        {
            editor.update(cx, |editor, cx| {
                editor.restore_unsent(&draft.text, window, cx);
            });
        }
        if let Some(open) = &mut self.open {
            open.page = index;
            open.editor = Some(editor);
            open.draft_path = Some(draft_path);
        }
    }

    fn reload_clean(&self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(path) = self.current_path() else {
            return;
        };
        let Some(editor) = self.current_editor() else {
            return;
        };
        if editor.read(cx).is_dirty() {
            return;
        }
        let Ok(text) = flowy_core::fs::read_to_string(&path) else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let _ = editor.apply_disk(&text, window, cx);
        });
    }

    fn commit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(editor) = self.current_editor() else {
            return true;
        };
        let Some(path) = self.current_path() else {
            return true;
        };
        let Some(draft) =
            self.open.as_ref().and_then(|open| open.draft_path.clone())
        else {
            return true;
        };
        let request = editor.read(cx).save_request();
        if !editor.read(cx).is_dirty() && !request.overwrite {
            return true;
        }
        let mode = if request.overwrite {
            SaveMode::Overwrite
        } else {
            SaveMode::Compare
        };
        match commit_text(&path, &request.text, &request.base_hash, mode) {
            Ok(TextSave::Stored { .. }) => {
                editor.update(cx, ManuscriptEditor::confirm_saved);
                let _ = clear_draft(&draft);
                self.save_failed = false;
                self.saved = true;
                true
            }
            Ok(TextSave::Stale { latest, .. }) => {
                editor.update(cx, |editor, cx| {
                    let _ = editor.apply_disk(&latest, window, cx);
                });
                self.save_failed = true;
                false
            }
            Err(_) => {
                self.save_failed = true;
                false
            }
        }
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(path) = self.current_path() else {
            return;
        };
        let Some(editor) = self.current_editor() else {
            return;
        };
        let Ok(text) = flowy_core::fs::read_to_string(&path) else {
            return;
        };
        editor.update(cx, |editor, cx| {
            editor.restore_unsent(&text, window, cx);
        });
        if let Some(draft) =
            self.open.as_ref().and_then(|open| open.draft_path.clone())
        {
            let _ = clear_draft(&draft);
        }
        self.save_failed = false;
        self.saved = false;
        cx.notify();
    }

    fn current_editor(&self) -> Option<gpui::Entity<ManuscriptEditor>> {
        self.open.as_ref().and_then(|open| open.editor.clone())
    }

    fn current_path(&self) -> Option<PathBuf> {
        let open = self.open.as_ref()?;
        open.pages.get(open.page).map(|page| page.path.clone())
    }

    fn dirty(&self, cx: &Context<'_, Self>) -> bool {
        self.current_editor()
            .is_some_and(|editor| editor.read(cx).is_dirty())
    }

    fn arm(&mut self, cx: &Context<'_, Self>) {
        self.watch = self.watch.wrapping_add(1);
        let token = self.watch;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep = this.update(cx, |desk, cx| {
                    if desk.watch != token {
                        return false;
                    }
                    desk.flush_draft(cx);
                    desk.poll(cx);
                    true
                });
                if !keep.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn flush_draft(&self, cx: &Context<'_, Self>) {
        let Some(open) = &self.open else {
            return;
        };
        let Some(editor) = &open.editor else {
            return;
        };
        let Some(path) = &open.draft_path else {
            return;
        };
        if !editor.read(cx).is_dirty() {
            return;
        }
        let request = editor.read(cx).save_request();
        if let Some(parent) = path.parent() {
            let _ = flowy_core::fs::create_dir_all(parent);
        }
        let _ = write_draft(path, &request.text, &request.base_hash);
    }

    fn poll(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_glance();
        let Some(open) = &self.open else {
            return;
        };
        if open.missing {
            return;
        }
        let dirty = open
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).is_dirty());
        if dirty {
            return;
        }
        let pages = manuscript_pages(&open.folder);
        let relatives_changed = pages.len() != open.pages.len()
            || pages
                .iter()
                .zip(&open.pages)
                .any(|(next, prev)| next.relative != prev.relative);
        let titles_changed = pages
            .iter()
            .zip(&open.pages)
            .any(|(next, prev)| next.title != prev.title);
        let text_changed = self.page_text_changed(&pages, cx);
        if relatives_changed || text_changed {
            self.incoming = Some(Incoming {
                pages,
                reload: true,
            });
            cx.notify();
        } else if titles_changed {
            self.incoming = Some(Incoming {
                pages,
                reload: false,
            });
            cx.notify();
        }
    }

    fn page_text_changed(
        &self,
        pages: &[ManuscriptPage],
        cx: &Context<'_, Self>,
    ) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let Some(relative) =
            open.pages.get(open.page).map(|page| &page.relative)
        else {
            return false;
        };
        let Some(page) = pages.iter().find(|page| &page.relative == relative)
        else {
            return true;
        };
        let Ok(text) = flowy_core::fs::read_to_string(&page.path) else {
            return false;
        };
        let Some(editor) = &open.editor else {
            return true;
        };
        content_hash(&text) != editor.read(cx).save_request().base_hash
    }

    fn apply_incoming(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(incoming) = self.incoming.take() else {
            return;
        };
        if self.dirty(cx) {
            self.incoming = Some(incoming);
            return;
        }
        let relative = self.open.as_ref().and_then(|open| {
            open.pages.get(open.page).map(|page| page.relative.clone())
        });
        let next_index = relative
            .as_ref()
            .and_then(|relative| {
                incoming
                    .pages
                    .iter()
                    .position(|page| &page.relative == relative)
            })
            .unwrap_or(0);
        let reload = incoming.reload;
        let pages_empty = incoming.pages.is_empty();
        if let Some(open) = &mut self.open {
            open.pages = incoming.pages;
            open.page = if pages_empty {
                0
            } else {
                next_index.min(open.pages.len().saturating_sub(1))
            };
        }
        if pages_empty {
            if let Some(open) = &mut self.open {
                open.editor = None;
                open.draft_path = None;
            }
            return;
        }
        if !reload {
            return;
        }
        let same_file = relative.is_some_and(|relative| {
            self.open.as_ref().is_some_and(|open| {
                open.pages
                    .get(open.page)
                    .is_some_and(|page| page.relative == relative)
            })
        });
        if same_file && self.current_editor().is_some() {
            self.reload_clean(window, cx);
            return;
        }
        self.load_page(next_index, window, cx);
    }

    fn refresh_glance(&mut self) {
        let Some(opus_id) = self.open.as_ref().map(|open| open.opus_id.clone())
        else {
            return;
        };
        let Ok(board) = film_board(&production_path(&self.catalog), &opus_id)
        else {
            return;
        };
        let selected_gone = self.open.as_ref().is_some_and(|open| {
            open.selected.as_ref().is_some_and(|id| {
                !board.clips.iter().any(|clip| &clip.id == id)
            })
        });
        if let Some(open) = &mut self.open {
            open.glance = board.glance;
            open.clips = board.clips;
            open.ticket = board.ticket;
            open.other_active = board.other_active;
            if selected_gone {
                open.selected = None;
            }
        }
        if selected_gone {
            self.film_edit.clear();
        }
    }

    fn render_shelf(&self, cx: &Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let (start, end) = shelf_window(self.entries.len(), 0, SHELF_WINDOW);
        let mut column = v_flex().w_full().gap(px(16.)).child(
            h_flex()
                .w_full()
                .items_start()
                .justify_between()
                .gap(px(16.))
                .child(
                    div().flex_1().min_w_0().child(
                        Text::new(TextRole::Body, self.text.lead.clone())
                            .theme(theme),
                    ),
                )
                .child(self.start_button(cx)),
        );
        if self.entries.is_empty() {
            column = column.child(self.empty_panel());
        }
        for entry in self.entries.iter().take(end).skip(start) {
            column = column.child(self.work_card(entry, cx));
        }
        scroll_area("creation-shelf", &theme)
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("creation-list")
                    .aria_label(self.text.list_label.clone())
                    .size_full()
                    .child(PageColumn::new().child(column)),
            )
            .into_any_element()
    }

    fn empty_panel(&self) -> AnyElement {
        let theme = self.theme;
        v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(20.))
            .rounded(theme.radius_card())
            .bg(theme.soft())
            .child(
                Text::new(TextRole::Body, self.text.empty_title.clone())
                    .theme(theme),
            )
            .child(
                Text::new(TextRole::Meta, self.text.empty_body.clone())
                    .theme(theme),
            )
            .into_any_element()
    }

    fn start_button(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        Button::new("creation-start", self.text.start.clone())
            .primary()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(|_this, _: &ClickEvent, _, cx| {
                cx.emit(CreationEvent::Start);
            }))
    }

    fn work_card(
        &self,
        entry: &OpusLibraryEntry,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let missing = entry.availability == OpusAvailability::MissingFolder;
        let meta = self.meta_line(entry);
        let description = if entry.logline.is_empty() {
            meta
        } else {
            format!("{meta} · {}", entry.logline)
        };
        let opus_id = entry.opus_id.clone();
        let talk_id = opus_id.clone();
        let film_id = opus_id.clone();
        ObjectCard::new(entry.title.clone())
            .id(SharedString::from(format!(
                "creation-card-{}",
                entry.opus_id
            )))
            .description(description)
            .icon(flowy_ui::icons::book().size(px(16.)))
            .theme(theme)
            .footer(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            SharedString::from(format!(
                                "creation-open-{}",
                                entry.opus_id
                            )),
                            self.text.open.clone(),
                        )
                        .ghost()
                        .disabled(missing)
                        .size(ControlSize::Small)
                        .theme(theme)
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| {
                                this.open_id(&opus_id, window, cx);
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!(
                                "creation-talk-{}",
                                entry.opus_id
                            )),
                            self.text.talk.clone(),
                        )
                        .disabled(missing)
                        .size(ControlSize::Small)
                        .theme(theme)
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.emit(CreationEvent::Continue(
                                    talk_id.clone(),
                                ));
                            },
                        )),
                    )
                    .child(self.film_button(
                        SharedString::from(format!(
                            "creation-film-{}",
                            entry.opus_id
                        )),
                        film_id,
                        missing,
                        cx,
                    )),
            )
    }

    fn film_button(
        &self,
        id: impl Into<gpui::ElementId>,
        opus_id: String,
        missing: bool,
        cx: &Context<'_, Self>,
    ) -> Button {
        let on_desk = self.open.as_ref().is_some_and(|open| {
            open.opus_id == opus_id && open.pane == Pane::Production
        });
        Button::new(id, self.text.film.clone())
            .primary()
            .disabled(missing || on_desk)
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_film(&opus_id, window, cx);
            }))
    }

    fn render_work(&self, cx: &Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let Some(open) = &self.open else {
            return div().into_any_element();
        };
        let manuscript = open.pane == Pane::Manuscript;
        let mut column = v_flex()
            .id("creation-desk")
            .aria_label(self.text.desk_label.clone())
            .flex_1()
            .min_h_0()
            .w_full()
            .gap(px(12.))
            .px(px(24.))
            .py(px(16.))
            .child(self.work_header(open, cx))
            .child(self.pane_row(manuscript, cx));
        if open.missing {
            column = column.child(
                Text::new(TextRole::Body, self.text.missing_open.clone())
                    .theme(theme),
            );
        } else if manuscript {
            column = column.child(self.manuscript_body(open, cx));
        } else {
            column = column.child(self.production_body(open, cx));
        }
        column.into_any_element()
    }

    fn work_header(
        &self,
        open: &OpenWork,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let dirty = self.dirty(cx);
        let note = if self.save_failed {
            self.text.save_failed.clone()
        } else if dirty {
            self.text.unsaved.clone()
        } else if self.saved {
            self.text.saved.clone()
        } else {
            String::new()
        };
        let mut meta = self.meta_line(&OpusLibraryEntry {
            opus_id: open.opus_id.clone(),
            title: open.title.clone(),
            kind: open.kind,
            folder: open.folder.display().to_string(),
            session_id: None,
            updated_unix_ms: 0,
            char_count: open.chars,
            availability: if open.missing {
                OpusAvailability::MissingFolder
            } else {
                OpusAvailability::Present
            },
            logline: open.logline.clone(),
        });
        if !note.is_empty() {
            meta = format!("{meta} · {note}");
        }
        let talk = open.opus_id.clone();
        let film = open.opus_id.clone();
        v_flex()
            .w_full()
            .gap(px(4.))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .flex_1()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                Button::new(
                                    "creation-back",
                                    self.text.back.clone(),
                                )
                                .ghost()
                                .size(ControlSize::Small)
                                .theme(theme)
                                .on_click(
                                    cx.listener(
                                        |this, _: &ClickEvent, window, cx| {
                                            this.close_work(window, cx);
                                        },
                                    ),
                                ),
                            )
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        Title::new(
                                            TitleLevel::Card,
                                            open.title.clone(),
                                        )
                                        .id("creation-open-title")
                                        .truncate()
                                        .theme(theme),
                                    )
                                    .child(
                                        Text::new(TextRole::Meta, meta)
                                            .id("creation-open-meta")
                                            .truncate()
                                            .theme(theme),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                Button::new(
                                    "creation-save",
                                    self.text.save.clone(),
                                )
                                .size(ControlSize::Small)
                                .disabled(!dirty)
                                .theme(theme)
                                .on_click(
                                    cx.listener(
                                        |this, _: &ClickEvent, window, cx| {
                                            let _ = this.commit(window, cx);
                                            cx.notify();
                                        },
                                    ),
                                ),
                            )
                            .child(
                                Button::new(
                                    "creation-discard",
                                    self.text.discard.clone(),
                                )
                                .ghost()
                                .size(ControlSize::Small)
                                .disabled(!dirty)
                                .theme(theme)
                                .on_click(
                                    cx.listener(
                                        |this, _: &ClickEvent, window, cx| {
                                            this.discard(window, cx);
                                        },
                                    ),
                                ),
                            )
                            .child(
                                Button::new(
                                    "creation-talk-open",
                                    self.text.talk.clone(),
                                )
                                .size(ControlSize::Small)
                                .disabled(open.missing)
                                .theme(theme)
                                .on_click(
                                    cx.listener(
                                        move |_, _: &ClickEvent, _, cx| {
                                            cx.emit(CreationEvent::Continue(
                                                talk.clone(),
                                            ));
                                        },
                                    ),
                                ),
                            )
                            .child(self.film_button(
                                "creation-film-open",
                                film,
                                open.missing,
                                cx,
                            )),
                    ),
            )
            .when(!open.logline.is_empty(), |column| {
                column.child(
                    Text::new(TextRole::Meta, open.logline.clone())
                        .id("creation-open-logline")
                        .truncate()
                        .theme(theme),
                )
            })
    }

    fn pane_row(
        &self,
        manuscript: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        h_flex()
            .gap(px(4.))
            .child(
                filter_chip(
                    "creation-pane-manuscript",
                    self.text.manuscript.clone(),
                    manuscript,
                    &theme,
                )
                .on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.reload_clean(window, cx);
                        this.set_pane(Pane::Manuscript, cx);
                    },
                )),
            )
            .child(
                filter_chip(
                    "creation-pane-production",
                    self.text.production.clone(),
                    !manuscript,
                    &theme,
                )
                .on_click(cx.listener(
                    |this, _: &ClickEvent, window, cx| {
                        this.set_pane(Pane::Production, cx);
                        this.focus_if_empty(window, cx);
                    },
                )),
            )
    }

    fn manuscript_body(
        &self,
        open: &OpenWork,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        if open.pages.is_empty() {
            return Text::new(TextRole::Body, self.text.no_pages.clone())
                .theme(theme)
                .into_any_element();
        }
        let mut chips = div()
            .id("creation-pages")
            .aria_label(self.text.pages_label.clone())
            .w_full()
            .flex()
            .flex_wrap()
            .gap(px(4.));
        for (index, page) in open.pages.iter().enumerate() {
            let selected = index == open.page;
            chips = chips.child(
                filter_chip(
                    SharedString::from(format!("creation-page-{index}")),
                    page.title.clone(),
                    selected,
                    &theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.select_page(index, window, cx);
                    },
                )),
            );
        }
        let mut body = v_flex().flex_1().min_h_0().gap(px(8.)).child(chips);
        if let Some(editor) = &open.editor {
            body = body.child(div().flex_1().min_h_0().child(editor.clone()));
        }
        body.into_any_element()
    }

    fn phase_label(&self, phase: PlanPhase) -> &str {
        match phase {
            PlanPhase::Established => &self.text.phase_established,
            PlanPhase::Setting => &self.text.phase_setting,
            PlanPhase::Storyboard => &self.text.phase_storyboard,
            PlanPhase::Generating => &self.text.phase_generating,
            PlanPhase::Review => &self.text.phase_review,
            PlanPhase::Assemble => &self.text.phase_assemble,
            PlanPhase::Delivered => &self.text.phase_delivered,
            PlanPhase::Paused => &self.text.phase_paused,
            PlanPhase::Cancelled => &self.text.phase_cancelled,
        }
    }

    fn meta_line(&self, entry: &OpusLibraryEntry) -> String {
        if entry.availability == OpusAvailability::MissingFolder {
            return self.text.missing.clone();
        }
        let chars = self.fill("library.opus.chars", entry.char_count);
        format!("{} · {chars}", self.kind_label(entry.kind))
    }

    fn fill(&self, key: &str, count: impl ToString) -> String {
        let text = count.to_string();
        let Some(i18n) = &self.i18n else {
            return text;
        };
        i18n.tf(key, &[("n", &text)])
    }

    fn kind_label(&self, kind: OpusKind) -> &str {
        match kind {
            OpusKind::Novel => &self.text.kind_novel,
            OpusKind::Screenplay => &self.text.kind_screenplay,
            OpusKind::Mixed => &self.text.kind_mixed,
            OpusKind::Unspecified => &self.text.kind_unspecified,
        }
    }
}

fn production_path(catalog: &Path) -> PathBuf {
    catalog.parent().unwrap_or(catalog).join("production.json")
}

fn draft_file(catalog: &Path, opus_id: &str, relative: &str) -> PathBuf {
    let mut safe = String::new();
    for ch in relative.chars() {
        if ch == '/' || ch == '\\' {
            safe.push('_');
        } else {
            safe.push(ch);
        }
    }
    catalog
        .parent()
        .unwrap_or(catalog)
        .join("drafts")
        .join(opus_id)
        .join(format!("{safe}.json"))
}

pub(super) fn desk_text(i18n: &I18n) -> DeskText {
    DeskText {
        lead: i18n.t("creation.lead"),
        empty_title: i18n.t("library.opus.empty"),
        empty_body: i18n.t("creation.empty.body"),
        start: i18n.t("creation.start"),
        open: i18n.t("creation.open"),
        talk: i18n.t("library.opus.continue"),
        film: i18n.t("creation.film"),
        back: i18n.t("creation.back"),
        manuscript: i18n.t("creation.manuscript"),
        production: i18n.t("creation.production"),
        save: i18n.t("creation.save"),
        discard: i18n.t("creation.discard"),
        unsaved: i18n.t("creation.unsaved"),
        saved: i18n.t("creation.saved"),
        save_failed: i18n.t("creation.save_failed"),
        no_pages: i18n.t("creation.no_pages"),
        missing_open: i18n.t("creation.missing_open"),
        phase_established: i18n.t("creation.phase.established"),
        phase_setting: i18n.t("creation.phase.setting"),
        phase_storyboard: i18n.t("creation.phase.storyboard"),
        phase_generating: i18n.t("creation.phase.generating"),
        phase_review: i18n.t("creation.phase.review"),
        phase_assemble: i18n.t("creation.phase.assemble"),
        phase_delivered: i18n.t("creation.phase.delivered"),
        phase_paused: i18n.t("creation.phase.paused"),
        phase_cancelled: i18n.t("creation.phase.cancelled"),
        editor_read: i18n.t("creation.editor.read"),
        editor_edit: i18n.t("creation.editor.edit"),
        editor_outline: i18n.t("creation.editor.outline"),
        editor_conflict: i18n.t("creation.editor.conflict"),
        editor_adopt: i18n.t("creation.editor.adopt"),
        editor_keep: i18n.t("creation.editor.keep"),
        kind_novel: i18n.t("library.opus.kind.novel"),
        kind_screenplay: i18n.t("library.opus.kind.screenplay"),
        kind_mixed: i18n.t("library.opus.kind.mixed"),
        kind_unspecified: i18n.t("library.opus.kind.unspecified"),
        missing: i18n.t("library.opus.missing"),
        list_label: i18n.t("a11y.creation_list"),
        desk_label: i18n.t("a11y.creation_desk"),
        pages_label: i18n.t("a11y.creation_pages"),
    }
}
