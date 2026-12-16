//! Short-film desk inside the creation page.
//!
//! The page shows one next step. Buttons write the production book. They do
//! not open the project session, and they do not call the gateway.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_media_gen::{
    ClipDraft, ClipState, ClipView, DeskAction, DeskError, SILENT_FILM_MARK,
    adopt_generated, check_assemble, clip_needs_prepare, confirm_submit,
    draft_folder, ensure_plan, prepare_shots, quote_ready, video_may_submit,
    with_shooting_conditions, withdraw_quote, write_clip,
};
use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, InputMode, Text, TextAreaField, TextRole, Title,
    TitleLevel, scroll_area,
};
use gpui::{
    AnyElement, ClickEvent, Context, IntoElement, SharedString, Window, div,
    prelude::*, px,
};
use gpui_kit::base::input::{InputEvent, TextareaState};

use super::{CreationDesk, OpenWork, production_path};

pub(super) struct FilmEdit {
    prompt: Option<gpui::Entity<TextareaState>>,
    prompt_sub: Option<gpui::Subscription>,
}

impl FilmEdit {
    pub(super) const fn new() -> Self {
        Self {
            prompt: None,
            prompt_sub: None,
        }
    }

    pub(super) fn clear(&mut self) {
        self.prompt = None;
        self.prompt_sub = None;
    }
}

enum NextStep {
    Start,
    Occupied,
    Draft,
    Repair(u32),
    Quote(u32),
    Confirm { count: u32, estimate: u64 },
    Wait(u32),
    Review(u32),
    Assemble,
}

struct ShotCounts {
    repair: u32,
    ready: u32,
    review: u32,
    waiting: u32,
    adopted: u32,
    total: u32,
}

impl CreationDesk {
    pub(super) fn open_film(
        &mut self,
        opus_id: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let same = self
            .open
            .as_ref()
            .is_some_and(|open| open.opus_id == opus_id);
        if !same {
            self.open_id(opus_id, window, cx);
        }
        let opened = self
            .open
            .as_ref()
            .is_some_and(|open| open.opus_id == opus_id);
        if !opened {
            return;
        }
        if let Some(open) = &mut self.open {
            open.pane = super::Pane::Production;
        }
        self.refresh_glance();
        self.focus_if_empty(window, cx);
        cx.notify();
    }

    pub(super) fn focus_if_empty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let empty = self.open.as_ref().is_some_and(|open| {
            open.selected.is_none() && !open.clips.is_empty()
        });
        if empty {
            self.rebind_shot(window, cx);
        }
    }

    pub(super) fn production_body(
        &self,
        open: &OpenWork,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut column = v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .gap(px(12.))
            .child(self.next_panel(open, cx));
        if !open.notice.is_empty() {
            column =
                column.child(self.note_line(&open.notice, open.notice_fault));
        }
        if open.glance.is_some() && !open.clips.is_empty() {
            column = column.child(self.shot_split(open, cx));
        }
        column.into_any_element()
    }

    fn next_panel(
        &self,
        open: &OpenWork,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let step = next_step(open);
        let counts = shot_counts(&open.clips);
        let mut panel = v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(16.))
            .rounded(theme.radius_card())
            .bg(theme.soft())
            .child(
                Text::new(TextRole::Body, self.step_sentence(open, &step))
                    .theme(theme),
            );
        if let Some(glance) = &open.glance {
            panel = panel.child(
                Text::new(
                    TextRole::Meta,
                    self.phase_label(glance.phase).to_string(),
                )
                .theme(theme),
            );
        }
        if counts.repair > 0 && matches!(step, NextStep::Confirm { .. }) {
            panel = panel.child(
                Text::new(
                    TextRole::Meta,
                    self.phrase_with(
                        "creation.film.next.also_repair",
                        "n",
                        &counts.repair.to_string(),
                    ),
                )
                .theme(theme),
            );
        }
        if counts.waiting > 0
            && !matches!(
                step,
                NextStep::Wait(_)
                    | NextStep::Start
                    | NextStep::Occupied
                    | NextStep::Draft
            )
        {
            panel = panel.child(
                Text::new(
                    TextRole::Meta,
                    self.phrase_with(
                        "creation.film.next.also_wait",
                        "n",
                        &counts.waiting.to_string(),
                    ),
                )
                .theme(theme),
            );
        }
        if open.glance.is_some()
            && let Some(id) = &open.other_active
        {
            panel = panel.child(self.note_line(
                &self.phrase_with("creation.film.other", "id", id),
                true,
            ));
        }
        panel
            .child(self.step_buttons(open, &step, cx))
            .into_any_element()
    }

    fn step_sentence(&self, open: &OpenWork, step: &NextStep) -> String {
        match step {
            NextStep::Start => self.phrase("creation.film.next.start"),
            NextStep::Occupied => self.phrase_with(
                "creation.film.next.occupied",
                "id",
                open.other_active.as_deref().unwrap_or(""),
            ),
            NextStep::Draft => self.phrase("creation.film.next.draft"),
            NextStep::Repair(count) => self.phrase_with(
                "creation.film.next.repair",
                "n",
                &count.to_string(),
            ),
            NextStep::Quote(count) => self.phrase_with(
                "creation.film.next.quote",
                "n",
                &count.to_string(),
            ),
            NextStep::Confirm { count, estimate } => {
                let shots = count.to_string();
                let price = estimate.to_string();
                self.phrase_pairs(
                    "creation.film.next.confirm",
                    &[("n", &shots), ("estimate", &price)],
                )
            }
            NextStep::Wait(count) => self.phrase_with(
                "creation.film.next.wait",
                "n",
                &count.to_string(),
            ),
            NextStep::Review(count) => self.phrase_with(
                "creation.film.next.review",
                "n",
                &count.to_string(),
            ),
            NextStep::Assemble => self.phrase("creation.film.next.assemble"),
        }
    }

    fn step_buttons(
        &self,
        open: &OpenWork,
        step: &NextStep,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut row = h_flex().w_full().flex_wrap().gap(px(8.));
        match step {
            NextStep::Start => {
                row = row.child(self.start_film_button(false, cx));
            }
            NextStep::Occupied => {
                row = row.child(self.start_film_button(true, cx));
            }
            NextStep::Draft => {
                row = row.child(self.draft_button(cx));
            }
            NextStep::Repair(_) => {
                row = row.child(self.prepare_button(cx));
            }
            NextStep::Quote(_) => {
                row = row.child(self.quote_button(cx));
            }
            NextStep::Confirm { .. } => {
                let ticket =
                    open.ticket.as_ref().map(|ticket| ticket.id.clone());
                row = row
                    .child(self.submit_button(ticket.clone(), cx))
                    .child(self.withdraw_button(ticket, cx));
            }
            NextStep::Wait(_) => {}
            NextStep::Review(_) => {
                row = row.child(self.review_button(cx));
            }
            NextStep::Assemble => {
                row = row.child(self.assemble_button(cx));
            }
        }
        row.into_any_element()
    }

    fn shot_split(
        &self,
        open: &OpenWork,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        h_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .gap(px(16.))
            .child(self.shot_list(open, cx))
            .child(self.shot_editor(open, cx).flex_1().min_w_0())
            .into_any_element()
    }

    fn shot_list(&self, open: &OpenWork, cx: &Context<'_, Self>) -> AnyElement {
        let theme = self.theme;
        let mut list = v_flex().w_full().gap(px(4.));
        for clip in &open.clips {
            let selected =
                open.selected.as_ref().is_some_and(|id| id == &clip.id);
            let label =
                format!("{} · {}", clip.id, self.phrase(state_key(clip.state)));
            let shot = clip.clone();
            let mut row = div()
                .id(SharedString::from(format!("creation-shot-{}", clip.id)))
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(theme.radius_card())
                .child(Text::new(TextRole::Body, label).theme(theme));
            if selected {
                row = row.bg(theme.soft());
            }
            if let Some(gap) = shot_gap(clip) {
                row = row.child(
                    div()
                        .text_sm()
                        .text_color(theme.status_attention())
                        .child(self.phrase(gap)),
                );
            } else {
                let preview = shot_preview(&clip.prompt);
                if !preview.is_empty() {
                    row = row
                        .child(Text::new(TextRole::Meta, preview).theme(theme));
                }
            }
            list = list.child(row.on_click(cx.listener(
                move |this, _: &ClickEvent, window, cx| {
                    this.bind_shot(&shot, window, cx);
                    cx.notify();
                },
            )));
        }
        scroll_area("creation-shots", &theme)
            .w(px(300.))
            .h_full()
            .child(list)
            .into_any_element()
    }

    fn shot_editor(
        &self,
        open: &OpenWork,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let theme = self.theme;
        let Some(clip) = selected_clip(open) else {
            return v_flex().child(
                Text::new(TextRole::Body, self.phrase("creation.film.pick"))
                    .theme(theme),
            );
        };
        let editable = clip_needs_prepare(clip.state);
        let mut column = v_flex().w_full().gap(px(8.)).child(
            Title::new(
                TitleLevel::Card,
                format!("{} · {}", clip.id, self.phrase(state_key(clip.state))),
            )
            .theme(theme),
        );
        if let Some(prompt) = &self.film_edit.prompt {
            let mode = if editable {
                InputMode::Editable
            } else {
                InputMode::ReadOnly
            };
            column = column.child(
                TextAreaField::new(
                    "creation-shot-prompt",
                    self.phrase("creation.film.prompt"),
                    prompt.clone(),
                )
                .height(px(160.))
                .mode(mode)
                .theme(theme),
            );
        }
        if editable {
            column = column.child(
                Text::new(
                    TextRole::Meta,
                    self.phrase("creation.film.save_hint"),
                )
                .theme(theme),
            );
        }
        column.child(self.save_button(clip.id, editable, cx))
    }

    fn start_film_button(
        &self,
        disabled: bool,
        cx: &Context<'_, Self>,
    ) -> Button {
        Button::new(
            "creation-film-start",
            self.phrase("creation.film.start_here"),
        )
        .primary()
        .size(ControlSize::Small)
        .disabled(disabled)
        .theme(self.theme)
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.run_start(window, cx);
        }))
    }

    fn prepare_button(&self, cx: &Context<'_, Self>) -> Button {
        Button::new("creation-prepare", self.phrase("creation.film.prepare"))
            .primary()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.run_prepare(window, cx);
            }))
    }

    fn draft_button(&self, cx: &Context<'_, Self>) -> Button {
        Button::new("creation-draft-shots", self.phrase("creation.film.draft"))
            .primary()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.run_draft(window, cx);
            }))
    }

    fn quote_button(&self, cx: &Context<'_, Self>) -> Button {
        Button::new("creation-quote", self.phrase("creation.film.quote"))
            .primary()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.run_quote(cx);
            }))
    }

    fn withdraw_button(
        &self,
        ticket: Option<String>,
        cx: &Context<'_, Self>,
    ) -> Button {
        let enabled = ticket.is_some();
        Button::new("creation-withdraw", self.phrase("creation.film.back_edit"))
            .ghost()
            .size(ControlSize::Small)
            .disabled(!enabled)
            .theme(self.theme)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let Some(ticket) = ticket.clone() else {
                    return;
                };
                this.run_withdraw(&ticket, cx);
            }))
    }

    fn submit_button(
        &self,
        ticket: Option<String>,
        cx: &Context<'_, Self>,
    ) -> Button {
        let enabled = ticket.is_some();
        Button::new("creation-submit", self.phrase("creation.film.submit"))
            .primary()
            .size(ControlSize::Small)
            .disabled(!enabled)
            .theme(self.theme)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let Some(ticket) = ticket.clone() else {
                    return;
                };
                this.run_submit(&ticket, cx);
            }))
    }

    fn review_button(&self, cx: &Context<'_, Self>) -> Button {
        Button::new(
            "creation-adopt-ready",
            self.phrase("creation.film.adopt_ready"),
        )
        .primary()
        .size(ControlSize::Small)
        .theme(self.theme)
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.run_review(cx);
        }))
    }

    fn assemble_button(&self, cx: &Context<'_, Self>) -> Button {
        Button::new("creation-assemble", self.phrase("creation.film.assemble"))
            .primary()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.run_assemble(cx);
            }))
    }

    fn save_button(
        &self,
        clip_id: String,
        enabled: bool,
        cx: &Context<'_, Self>,
    ) -> Button {
        Button::new("creation-save-shot", self.phrase("creation.film.save"))
            .size(ControlSize::Small)
            .disabled(!enabled)
            .theme(self.theme)
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.run_save(&clip_id, window, cx);
            }))
    }

    fn note_line(&self, text: &str, fault: bool) -> AnyElement {
        let theme = self.theme;
        let color = if fault {
            theme.status_attention()
        } else {
            theme.muted()
        };
        div()
            .text_sm()
            .text_color(color)
            .child(text.to_string())
            .into_any_element()
    }

    fn bind_shot(
        &mut self,
        clip: &ClipView,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let text = clip.prompt.clone();
        let state = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_value(text, window, cx);
            state
        });
        self.film_edit.prompt_sub =
            Some(cx.subscribe(&state, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }));
        self.film_edit.prompt = Some(state);
        if let Some(open) = &mut self.open {
            open.selected = Some(clip.id.clone());
        }
    }

    fn rebind_shot(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let clip = self.open.as_ref().and_then(|open| {
            let selected = open.selected.as_ref().and_then(|id| {
                open.clips.iter().find(|clip| &clip.id == id).cloned()
            });
            selected.or_else(|| {
                open.clips
                    .iter()
                    .find(|clip| clip_needs_prepare(clip.state))
                    .cloned()
                    .or_else(|| open.clips.first().cloned())
            })
        });
        if let Some(clip) = clip {
            self.bind_shot(&clip, window, cx);
        }
    }

    fn run_start(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(opus_id) = self.opus_id() else {
            return;
        };
        let path = self.book_path();
        let plan_id = match ensure_plan(&path, &opus_id) {
            Ok(DeskAction::Plan { plan_id, .. }) => plan_id,
            Ok(_) => return,
            Err(error) => {
                self.fail(&error, cx);
                return;
            }
        };
        let Some(folder) = self.work_folder() else {
            return;
        };
        match draft_folder(&path, &plan_id, &folder) {
            Ok(action) => {
                self.finish(action, cx);
                self.rebind_shot(window, cx);
            }
            Err(error) => {
                self.refresh_glance();
                self.fail(&error, cx);
            }
        }
    }

    fn run_prepare(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(plan_id) = self.plan_id() else {
            self.fail(&missing_plan(), cx);
            return;
        };
        self.save_open_shot(&plan_id, cx);
        let path = self.book_path();
        match prepare_shots(&path, &plan_id) {
            Ok(action) => {
                self.finish(action, cx);
                self.rebind_shot(window, cx);
            }
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_draft(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(plan_id) = self.plan_id() else {
            self.fail(&missing_plan(), cx);
            return;
        };
        let Some(folder) = self.work_folder() else {
            return;
        };
        let path = self.book_path();
        match draft_folder(&path, &plan_id, &folder) {
            Ok(action) => {
                self.finish(action, cx);
                self.rebind_shot(window, cx);
            }
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_quote(&mut self, cx: &mut Context<'_, Self>) {
        let Some(plan_id) = self.plan_id() else {
            self.fail(&missing_plan(), cx);
            return;
        };
        let path = self.book_path();
        match quote_ready(&path, &plan_id, unix_now()) {
            Ok(action) => self.finish(action, cx),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_withdraw(&mut self, ticket_id: &str, cx: &mut Context<'_, Self>) {
        let path = self.book_path();
        match withdraw_quote(&path, ticket_id) {
            Ok(action) => self.finish(action, cx),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_submit(&mut self, ticket_id: &str, cx: &mut Context<'_, Self>) {
        let path = self.book_path();
        match confirm_submit(&path, ticket_id, unix_now()) {
            Ok(action) => self.finish(action, cx),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_review(&mut self, cx: &mut Context<'_, Self>) {
        let Some(plan_id) = self.plan_id() else {
            self.fail(&missing_plan(), cx);
            return;
        };
        let path = self.book_path();
        match adopt_generated(&path, &plan_id) {
            Ok(action) => self.finish(action, cx),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_assemble(&mut self, cx: &mut Context<'_, Self>) {
        let Some(plan_id) = self.plan_id() else {
            self.fail(&missing_plan(), cx);
            return;
        };
        let path = self.book_path();
        match check_assemble(&path, &plan_id) {
            Ok(action) => self.finish(action, cx),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn run_save(
        &mut self,
        clip_id: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(plan_id) = self.plan_id() else {
            self.fail(&missing_plan(), cx);
            return;
        };
        let Some(draft) = self.shot_draft(clip_id, cx) else {
            return;
        };
        let path = self.book_path();
        match write_clip(&path, &plan_id, draft) {
            Ok(action) => {
                self.finish(action, cx);
                self.rebind_shot(window, cx);
            }
            Err(error) => self.fail(&error, cx),
        }
    }

    fn save_open_shot(&self, plan_id: &str, cx: &Context<'_, Self>) {
        let Some(clip_id) =
            self.open.as_ref().and_then(|open| open.selected.clone())
        else {
            return;
        };
        let editable = self.open.as_ref().is_some_and(|open| {
            open.clips
                .iter()
                .find(|clip| clip.id == clip_id)
                .is_some_and(|clip| clip_needs_prepare(clip.state))
        });
        if !editable {
            return;
        }
        let Some(draft) = self.shot_draft(&clip_id, cx) else {
            return;
        };
        drop(write_clip(&self.book_path(), plan_id, draft));
    }

    fn shot_draft(
        &self,
        clip_id: &str,
        cx: &Context<'_, Self>,
    ) -> Option<ClipDraft> {
        let open = self.open.as_ref()?;
        let clip = open.clips.iter().find(|clip| clip.id == clip_id)?;
        let prompt = self.film_edit.prompt.as_ref().map_or_else(
            || clip.prompt.clone(),
            |state| state.read(cx).value().to_string(),
        );
        Some(with_shooting_conditions(ClipDraft {
            id: clip.id.clone(),
            join: clip.join,
            prompt,
            video: clip.video,
            frames: clip.frames,
            script_blocked: clip.script_blocked,
            source_hash: clip.source_hash.clone(),
        }))
    }

    fn finish(&mut self, action: DeskAction, cx: &mut Context<'_, Self>) {
        let fault = matches!(action, DeskAction::Prepared { ready: 0, .. });
        let text = self.action_text(&action);
        self.refresh_glance();
        self.set_notice(text, fault);
        cx.notify();
    }

    fn fail(&mut self, error: &DeskError, cx: &mut Context<'_, Self>) {
        let text = self.fault_text(error);
        self.set_notice(text, true);
        cx.notify();
    }

    fn set_notice(&mut self, text: String, fault: bool) {
        if let Some(open) = &mut self.open {
            open.notice = text;
            open.notice_fault = fault;
        }
    }

    fn opus_id(&self) -> Option<String> {
        self.open.as_ref().map(|open| open.opus_id.clone())
    }

    fn plan_id(&self) -> Option<String> {
        self.open.as_ref().and_then(|open| {
            open.glance.as_ref().map(|glance| glance.plan_id.clone())
        })
    }

    fn work_folder(&self) -> Option<PathBuf> {
        self.open.as_ref().map(|open| open.folder.clone())
    }

    fn book_path(&self) -> PathBuf {
        production_path(&self.catalog)
    }

    fn phrase(&self, key: &str) -> String {
        self.i18n
            .as_ref()
            .map_or_else(|| key.to_owned(), |i18n| i18n.t(key))
    }

    fn phrase_with(&self, key: &str, name: &str, value: &str) -> String {
        self.i18n.as_ref().map_or_else(
            || value.to_owned(),
            |i18n| i18n.tf(key, &[(name, value)]),
        )
    }

    fn phrase_pairs(&self, key: &str, pairs: &[(&str, &str)]) -> String {
        self.i18n
            .as_ref()
            .map_or_else(|| key.to_owned(), |i18n| i18n.tf(key, pairs))
    }

    fn action_text(&self, action: &DeskAction) -> String {
        match action {
            DeskAction::Plan { plan_id, .. } => {
                self.phrase_with("creation.film.done.plan", "id", plan_id)
            }
            DeskAction::Clip { clip_id, .. } => {
                self.phrase_with("creation.film.done.clip", "id", clip_id)
            }
            DeskAction::Drafted { written, .. } => self.phrase_with(
                "creation.film.done.draft",
                "n",
                &written.to_string(),
            ),
            DeskAction::Quote { estimate, .. } => self.phrase_with(
                "creation.film.done.quote",
                "n",
                &estimate.to_string(),
            ),
            DeskAction::Withdrawn { .. } => {
                self.phrase("creation.film.done.withdraw")
            }
            DeskAction::Submitted { .. } => {
                self.phrase("creation.film.done.submit")
            }
            DeskAction::Adopted { clip_id } => {
                self.phrase_with("creation.film.done.adopt", "id", clip_id)
            }
            DeskAction::Prepared { ready, held } => {
                if *ready == 0 {
                    self.phrase_with(
                        "creation.film.done.prepare_held",
                        "n",
                        &held.to_string(),
                    )
                } else {
                    self.phrase_with(
                        "creation.film.done.prepare",
                        "n",
                        &ready.to_string(),
                    )
                }
            }
            DeskAction::Reviewed { adopted } => self.phrase_with(
                "creation.film.done.review",
                "n",
                &adopted.to_string(),
            ),
            DeskAction::Assembled => self.phrase("creation.film.done.assemble"),
            DeskAction::AssembleWaiting => {
                self.phrase("creation.film.done.assemble_wait")
            }
        }
    }

    fn fault_text(&self, error: &DeskError) -> String {
        let key = match error.code {
            "missing" => "creation.film.fault.missing",
            "revision" => "creation.film.fault.revision",
            "occupied" => "creation.film.fault.occupied",
            "preflight" => "creation.film.fault.preflight",
            "ticket" => "creation.film.fault.ticket",
            "balance" => "creation.film.fault.balance",
            "consent" => "creation.film.fault.consent",
            "adopt" => "creation.film.fault.adopt",
            "attempts" => "creation.film.fault.attempts",
            "assemble_blocked" => "creation.film.fault.assemble_blocked",
            "attention" => "creation.film.fault.attention",
            "continuation_limit" => "creation.film.fault.continuation_limit",
            "manuscript" => "creation.film.fault.manuscript",
            "empty" => "creation.film.fault.empty",
            _ => "creation.film.fault.book",
        };
        if error.code == "occupied" {
            self.phrase_with(key, "id", &error.detail)
        } else {
            self.phrase(key)
        }
    }
}

fn next_step(open: &OpenWork) -> NextStep {
    if open.glance.is_none() {
        if open.other_active.is_some() {
            return NextStep::Occupied;
        }
        return NextStep::Start;
    }
    if let Some(ticket) = &open.ticket {
        return NextStep::Confirm {
            count: u32::try_from(ticket.clip_ids.len()).unwrap_or(u32::MAX),
            estimate: ticket.estimate,
        };
    }
    let counts = shot_counts(&open.clips);
    if counts.repair > 0 {
        return NextStep::Repair(counts.repair);
    }
    if counts.review > 0 {
        return NextStep::Review(counts.review);
    }
    if counts.waiting > 0 {
        return NextStep::Wait(counts.waiting);
    }
    if counts.total == 0 {
        return NextStep::Draft;
    }
    if counts.ready > 0 {
        return NextStep::Quote(counts.ready);
    }
    if counts.adopted == counts.total {
        return NextStep::Assemble;
    }
    NextStep::Wait(0)
}

fn shot_counts(clips: &[ClipView]) -> ShotCounts {
    ShotCounts {
        repair: count_where(clips, |clip| clip_needs_prepare(clip.state)),
        ready: count_where(clips, |clip| clip.state == ClipState::Ready),
        review: count_where(clips, |clip| clip.state == ClipState::Generated),
        waiting: count_where(clips, |clip| {
            matches!(
                clip.state,
                ClipState::Submitting
                    | ClipState::Generating
                    | ClipState::SubmitUnknown
            )
        }),
        adopted: count_where(clips, |clip| clip.state == ClipState::Adopted),
        total: u32::try_from(clips.len()).unwrap_or(u32::MAX),
    }
}

fn count_where(clips: &[ClipView], keep: impl Fn(&ClipView) -> bool) -> u32 {
    u32::try_from(clips.iter().filter(|clip| keep(clip)).count())
        .unwrap_or(u32::MAX)
}

fn selected_clip(open: &OpenWork) -> Option<ClipView> {
    let id = open.selected.as_ref()?;
    open.clips.iter().find(|clip| &clip.id == id).cloned()
}

fn shot_gap(clip: &ClipView) -> Option<&'static str> {
    if !clip_needs_prepare(clip.state) {
        return None;
    }
    if clip.script_blocked {
        return Some("creation.film.reason.script");
    }
    if clip.prompt.trim().is_empty() {
        return Some("creation.film.reason.empty");
    }
    if clip.video && !clip.prompt.contains(SILENT_FILM_MARK) {
        return Some("creation.film.reason.mark");
    }
    let frames_ok = if clip.video {
        video_may_submit(clip.join, clip.frames, false)
    } else {
        clip.frames.sheet && clip.frames.layout
    };
    if frames_ok {
        None
    } else {
        Some("creation.film.reason.frames")
    }
}

fn shot_preview(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|line| !line.trim().is_empty())
        .map_or("", str::trim);
    let clipped: String = line.chars().take(42).collect();
    if line.chars().count() > 42 {
        format!("{clipped}…")
    } else {
        clipped
    }
}

const fn state_key(state: ClipState) -> &'static str {
    match state {
        ClipState::Planned => "creation.clip.planned",
        ClipState::Ready => "creation.clip.ready",
        ClipState::Blocked => "creation.clip.blocked",
        ClipState::AwaitingApproval => "creation.clip.awaiting_approval",
        ClipState::Submitting => "creation.clip.submitting",
        ClipState::SubmitUnknown => "creation.clip.submit_unknown",
        ClipState::Generating => "creation.clip.generating",
        ClipState::Generated => "creation.clip.generated",
        ClipState::Adopted => "creation.clip.adopted",
        ClipState::Rejected => "creation.clip.rejected",
        ClipState::Failed => "creation.clip.failed",
        ClipState::Stale => "creation.clip.stale",
    }
}

const fn missing_plan() -> DeskError {
    DeskError {
        code: "missing",
        detail: String::new(),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
