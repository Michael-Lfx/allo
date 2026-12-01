use super::FlowyApp;
use crate::persona::{
    ABOUT_MAX, INSTRUCTIONS_MAX, KNOWLEDGE_MAX, Knowledge, NAME_MAX, Profile,
    limited, read_patch, save,
};
use flowy_ui as theme;
use gpui::{
    ClipboardItem, Context, Entity, FontWeight, Window, div, prelude::*, px,
};
use gpui_kit::base::input::{InputState, TextareaState};

mod personalization;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Profile,
    Knowledge,
}

impl FlowyApp {
    pub fn more_canvas(
        &self,
        window: &mut gpui::Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .id("more-page")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.personal_canvas(window, cx))
    }

    pub(super) fn more_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        if self.active_dialog == super::state::ActiveDialog::Knowledge {
            self.knowledge_dialog(cx).into_any_element()
        } else {
            self.import_dialog(cx).into_any_element()
        }
    }

    // `InputState` can only be rewritten through a `Window`, and these run from
    // `Context::subscribe` callbacks, which have none. The stored profile is
    // still bounded (`persona::save` -> `bounded`), and the knowledge dialog
    // keeps its live counter, so no keystroke clamp happens here.
    pub(super) fn touch_profile(&self, cx: &mut Context<'_, Self>) {
        self.write_profile(cx);
        cx.notify();
    }

    #[expect(
        clippy::unused_self,
        reason = "these are change notifiers whose call sites read as app.touch_*"
    )]
    pub(super) fn touch_paste(&self, cx: &mut Context<'_, Self>) {
        cx.notify();
    }

    #[expect(
        clippy::unused_self,
        reason = "these are change notifiers whose call sites read as app.touch_*"
    )]
    pub(super) fn touch_knowledge_name(&self, cx: &mut Context<'_, Self>) {
        cx.notify();
    }

    #[expect(
        clippy::unused_self,
        reason = "these are change notifiers whose call sites read as app.touch_*"
    )]
    pub(super) fn touch_knowledge_usage(&self, cx: &mut Context<'_, Self>) {
        cx.notify();
    }

    #[expect(
        clippy::unused_self,
        reason = "these are change notifiers whose call sites read as app.touch_*"
    )]
    pub(super) fn touch_knowledge_body(&self, cx: &mut Context<'_, Self>) {
        cx.notify();
    }

    fn knowledge_pane(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut pane = div().flex().flex_col().gap(px(12.)).child(
            div().flex().justify_end().child(
                theme::Button::new("open-add-knowledge", self.t("more.add"))
                    .variant(theme::ControlVariant::Primary)
                    .icon(theme::icons::plus())
                    .render(
                        &self.theme,
                        cx.listener(|app, _event, _window, cx| {
                            app.open_knowledge_dialog(cx);
                        }),
                    ),
            ),
        );
        if self.persona.knowledge.is_empty() {
            pane = pane.child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .child(self.t("more.knowledge_empty")),
            );
        }
        for (index, item) in self.persona.knowledge.iter().enumerate() {
            pane = pane.child(self.knowledge_row(index, item, cx));
        }
        pane
    }

    fn knowledge_row(
        &self,
        index: usize,
        item: &Knowledge,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let helper_size = self.theme.helper_size();
        div()
            .w_full()
            .p(px(12.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(self.theme.control_line_height())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(item.name.clone()),
                    )
                    .child(
                        theme::Button::new(
                            format!("knowledge-remove-{index}"),
                            self.t("more.remove"),
                        )
                        .variant(theme::ControlVariant::Danger)
                        .size(theme::ControlSize::Small)
                        .min_width(px(72.))
                        .render(
                            &self.theme,
                            cx.listener(move |app, _event, _window, cx| {
                                app.remove_knowledge(index, cx);
                            }),
                        ),
                    ),
            )
            .when(!item.usage.is_empty(), |row| {
                row.child(
                    div()
                        .font(theme::ui_font())
                        .text_size(helper_size)
                        .line_height(helper_size * 1.5)
                        .text_color(self.theme.muted())
                        .child(item.usage.clone()),
                )
            })
            .when(!item.body.is_empty(), |row| {
                row.child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .line_height(self.theme.multiline_line_height())
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(item.body.clone()),
                )
            })
    }

    fn import_dialog(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let prompt = self.import_prompt();
        let ready =
            !self.persona.import_paste.read(cx).value().trim().is_empty();
        let helper_size = self.theme.helper_size();
        let mut body = dialog_fields()
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("more.import_lead")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(step_heading(
                        &self.theme,
                        "1",
                        self.t("more.import_step_copy"),
                    ))
                    .child(self.copy_button(cx)),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("more.import_step_copy_body")),
            )
            .child(prompt_box(&self.theme, &prompt));
        if let Some(key) = self.persona.status {
            body = body.child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(self.theme.status_verified())
                    .child(self.t(key)),
            );
        }
        let paste_label = self.t("more.import_step_paste");
        let body = body
            .child(step_heading(&self.theme, "2", paste_label.clone()))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("more.import_step_paste_body")),
            )
            .child(
                theme::TextAreaField::new(
                    "import-paste",
                    paste_label,
                    self.persona.import_paste.clone(),
                )
                .placeholder(self.t("more.import_placeholder"))
                .height(px(120.))
                .render(&self.theme, cx)
                .on_action(cx.listener({
                    let state = self.persona.import_paste.clone();
                    move |app, _: &flowy_studio::SubmitComposer, window, cx| {
                        app.insert_line_break(&state, window, cx);
                    }
                })),
            );
        let shell = theme::ModalShell::new(
            "import-memory-dialog",
            self.t("more.import_title"),
        )
        .layer_id("more-layer")
        .size(theme::ModalSize::Medium)
        .title(self.t("more.import_title"))
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _event, _window, cx| {
                app.close_more_dialog(cx);
            }),
        )
        .scroll_a11y_label(self.t("a11y.scroll_import_memory"))
        .body(body)
        .footer_leading(self.cancel_button("cancel-import", cx))
        .footer(self.confirm_button(
            "confirm-import",
            "more.import_action",
            ready,
            cx,
        ));
        #[cfg(test)]
        let shell = shell.debug_selector("import-memory-dialog-bounds");
        shell.render(&self.theme, &self.ui, cx)
    }

    fn knowledge_dialog(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let ready = !self
            .persona
            .knowledge_name
            .read(cx)
            .value()
            .trim()
            .is_empty();
        let count = self.count_text(
            self.persona.knowledge_body.read(cx).value().as_str(),
            KNOWLEDGE_MAX,
        );
        let name_label = self.t("more.knowledge_name");
        let when_label = self.t("more.knowledge_when");
        let body_label = self.t("more.knowledge_body");
        let body = dialog_fields()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_label(&self.theme, name_label.clone()))
                    .child(single_line(
                        cx,
                        &self.theme,
                        "knowledge-name",
                        name_label,
                        self.persona.knowledge_name.clone(),
                        self.t("more.knowledge_name_placeholder"),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_label(&self.theme, when_label.clone()))
                    .child(single_line(
                        cx,
                        &self.theme,
                        "knowledge-usage",
                        when_label,
                        self.persona.knowledge_usage.clone(),
                        self.t("more.knowledge_when_placeholder"),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_label(&self.theme, body_label.clone()))
                    .child(counted_area(
                        cx,
                        &self.theme,
                        "knowledge-body",
                        body_label,
                        self.persona.knowledge_body.clone(),
                        self.t("more.knowledge_body_placeholder"),
                        count,
                        140.,
                    )),
            );
        let shell = theme::ModalShell::new(
            "add-knowledge-dialog",
            self.t("more.add_title"),
        )
        .layer_id("more-layer")
        .size(theme::ModalSize::Medium)
        .title(self.t("more.add_title"))
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _event, _window, cx| {
                app.close_more_dialog(cx);
            }),
        )
        .scroll_a11y_label(self.t("a11y.scroll_add_knowledge"))
        .body(body)
        .footer_leading(self.cancel_button("cancel-knowledge", cx))
        .footer(self.confirm_button(
            "save-knowledge",
            "more.save",
            ready,
            cx,
        ));
        #[cfg(test)]
        let shell = shell.debug_selector("add-knowledge-dialog-bounds");
        shell.render(&self.theme, &self.ui, cx)
    }

    fn copy_button(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("copy-import-prompt", self.t("more.copy"))
            .variant(theme::ControlVariant::Secondary)
            .size(theme::ControlSize::Small)
            .min_width(px(72.))
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.copy_import_prompt(cx);
                }),
            )
    }

    fn cancel_button(
        &self,
        id: &'static str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        theme::Button::new(id, self.t("more.cancel"))
            .variant(theme::ControlVariant::Secondary)
            .min_width(px(72.))
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.close_more_dialog(cx);
                }),
            )
    }

    fn confirm_button(
        &self,
        id: &'static str,
        key: &'static str,
        ready: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        theme::Button::new(id, self.t(key))
            .variant(theme::ControlVariant::Primary)
            .min_width(px(72.))
            .disabled(!ready)
            .render(
                &self.theme,
                cx.listener(move |app, _, _, cx| {
                    cx.stop_propagation();
                    if key == "more.save" {
                        app.commit_knowledge(cx);
                    } else {
                        app.apply_import(cx);
                    }
                }),
            )
    }

    fn open_import(&mut self, cx: &mut Context<'_, Self>) {
        self.activate_dialog(super::state::ActiveDialog::Import, cx);
        self.persona.status = None;
        self.set_textarea_text(&self.persona.import_paste, "", cx);
        cx.notify();
    }

    fn open_knowledge_dialog(&mut self, cx: &mut Context<'_, Self>) {
        self.activate_dialog(super::state::ActiveDialog::Knowledge, cx);
        self.persona.status = None;
        self.set_input_text(&self.persona.knowledge_name, "", cx);
        self.set_input_text(&self.persona.knowledge_usage, "", cx);
        self.set_textarea_text(&self.persona.knowledge_body, "", cx);
        cx.notify();
    }

    fn close_more_dialog(&mut self, cx: &mut Context<'_, Self>) {
        self.active_dialog = super::state::ActiveDialog::None;
        self.persona.status = None;
        cx.notify();
    }

    fn copy_import_prompt(&mut self, cx: &mut Context<'_, Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.import_prompt()));
        self.persona.status = Some("more.copied");
        cx.notify();
    }

    fn apply_import(&mut self, cx: &mut Context<'_, Self>) {
        let text = self
            .persona
            .import_paste
            .read(cx)
            .value()
            .trim()
            .to_string();
        if text.is_empty() {
            return;
        }
        let nickname = self.t("more.label_nickname");
        let occupation = self.t("more.label_occupation");
        let about = self.t("more.label_about");
        let instructions = self.t("more.label_instructions");
        let none = self.t("more.none");
        let patch = read_patch(
            &text,
            &nickname,
            &occupation,
            &about,
            &instructions,
            &none,
        );
        let next_nickname =
            patch.nickname.map(|value| limited(&value, NAME_MAX));
        let next_occupation =
            patch.occupation.map(|value| limited(&value, NAME_MAX));
        let next_about = patch.about.map(|value| limited(&value, ABOUT_MAX));
        let next_instructions = patch
            .instructions
            .map(|value| limited(&value, INSTRUCTIONS_MAX));
        if let Some(value) = &next_nickname {
            self.set_input_text(&self.persona.nickname, value.as_str(), cx);
        }
        if let Some(value) = &next_occupation {
            self.set_input_text(&self.persona.occupation, value.as_str(), cx);
        }
        if let Some(value) = &next_about {
            self.set_textarea_text(&self.persona.about, value.as_str(), cx);
        }
        if let Some(value) = &next_instructions {
            self.set_textarea_text(
                &self.persona.instructions,
                value.as_str(),
                cx,
            );
        }
        let wrote = next_nickname.is_some()
            || next_occupation.is_some()
            || next_about.is_some()
            || next_instructions.is_some();
        // Queued text lands on the next frame and the editing engine emits no
        // change event for it, so the imported profile is persisted here from
        // the resolved values instead of from the still-stale inputs.
        let profile = Profile {
            nickname: next_nickname.unwrap_or_else(|| {
                self.persona.nickname.read(cx).value().to_string()
            }),
            occupation: next_occupation.unwrap_or_else(|| {
                self.persona.occupation.read(cx).value().to_string()
            }),
            about: next_about.unwrap_or_else(|| {
                self.persona.about.read(cx).value().to_string()
            }),
            instructions: next_instructions.unwrap_or_else(|| {
                self.persona.instructions.read(cx).value().to_string()
            }),
            knowledge: self.persona.knowledge.clone(),
        };
        save(self.store.root(), &profile);
        self.set_textarea_text(&self.persona.import_paste, "", cx);
        self.active_dialog = super::state::ActiveDialog::None;
        self.persona.status = None;
        self.persona.tab = Tab::Profile;
        self.notice = Some(if wrote {
            "more.import_saved"
        } else {
            "more.import_none"
        });
        self.sync_studio_surface(cx);
        cx.notify();
    }

    fn commit_knowledge(&mut self, cx: &mut Context<'_, Self>) {
        let name = limited(
            self.persona.knowledge_name.read(cx).value().trim(),
            NAME_MAX,
        );
        if name.is_empty() {
            return;
        }
        let usage = limited(
            self.persona.knowledge_usage.read(cx).value().trim(),
            NAME_MAX,
        );
        let body = limited(
            self.persona.knowledge_body.read(cx).value().as_str(),
            KNOWLEDGE_MAX,
        );
        self.persona.knowledge.push(Knowledge { name, usage, body });
        self.set_input_text(&self.persona.knowledge_name, "", cx);
        self.set_input_text(&self.persona.knowledge_usage, "", cx);
        self.set_textarea_text(&self.persona.knowledge_body, "", cx);
        self.active_dialog = super::state::ActiveDialog::None;
        self.write_profile(cx);
        self.notice = Some("more.knowledge_saved");
        self.sync_studio_surface(cx);
        cx.notify();
    }

    fn remove_knowledge(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if index < self.persona.knowledge.len() {
            self.persona.knowledge.remove(index);
            self.write_profile(cx);
            cx.notify();
        }
    }

    fn write_profile(&self, cx: &Context<'_, Self>) {
        let profile = Profile {
            nickname: self.persona.nickname.read(cx).value().to_string(),
            occupation: self.persona.occupation.read(cx).value().to_string(),
            about: self.persona.about.read(cx).value().to_string(),
            instructions: self
                .persona
                .instructions
                .read(cx)
                .value()
                .to_string(),
            knowledge: self.persona.knowledge.clone(),
        };
        save(self.store.root(), &profile);
    }

    fn import_prompt(&self) -> String {
        let nickname = self.t("more.label_nickname");
        let occupation = self.t("more.label_occupation");
        let about = self.t("more.label_about");
        let instructions = self.t("more.label_instructions");
        let none = self.t("more.none");
        self.tf(
            "more.import_prompt",
            &[
                ("nickname", &nickname),
                ("occupation", &occupation),
                ("about", &about),
                ("instructions", &instructions),
                ("none", &none),
            ],
        )
    }

    fn count_text(&self, value: &str, max: usize) -> String {
        let count = value.chars().count().to_string();
        let max = max.to_string();
        self.tf("more.count", &[("count", &count), ("max", &max)])
    }
}

fn dialog_fields() -> gpui::Div {
    div().w_full().min_w_0().flex().flex_col().gap(px(12.))
}

fn single_line(
    cx: &Context<'_, FlowyApp>,
    theme: &flowy_ui::ResolvedTheme,
    id: &'static str,
    label: String,
    state: Entity<InputState>,
    placeholder: String,
) -> impl IntoElement {
    theme::TextField::new(id, label, state)
        .placeholder(placeholder)
        .render(theme, cx)
}

#[expect(
    clippy::too_many_arguments,
    reason = "matches single_line plus char counter and explicit textarea height"
)]
fn counted_area(
    cx: &Context<'_, FlowyApp>,
    theme: &flowy_ui::ResolvedTheme,
    id: &'static str,
    label: String,
    state: Entity<TextareaState>,
    placeholder: String,
    count: String,
    height: f32,
) -> impl IntoElement {
    let helper_size = theme.helper_size();
    let input = theme::TextAreaField::new(id, label, state.clone())
        .placeholder(placeholder)
        .height(px(height))
        .render(theme, cx)
        .on_action(cx.listener(
            move |app, _: &flowy_studio::SubmitComposer, window, cx| {
                app.insert_line_break(&state, window, cx);
            },
        ));
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(input)
        .child(
            div()
                .font(theme::ui_font())
                .text_size(helper_size)
                .line_height(helper_size * 1.5)
                .text_color(theme.muted())
                .child(count),
        )
}

fn field_label(
    theme: &flowy_ui::ResolvedTheme,
    text: String,
) -> impl IntoElement {
    div()
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .child(text)
}

fn step_heading(
    theme: &flowy_ui::ResolvedTheme,
    number: &str,
    title: String,
) -> impl IntoElement {
    let helper_size = theme.helper_size();
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .size(px(22.))
                .flex_none()
                .rounded_full()
                .bg(theme.soft())
                .flex()
                .items_center()
                .justify_center()
                .font(theme::ui_font())
                .text_size(helper_size)
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .child(number.to_string()),
        )
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.section_title_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.ink())
                .child(title),
        )
}

fn prompt_box(theme: &flowy_ui::ResolvedTheme, text: &str) -> impl IntoElement {
    let helper_size = theme.helper_size();
    let mut box_ = div()
        .w_full()
        .p(px(12.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft())
        .flex()
        .flex_col()
        .gap(px(4.));
    for line in text.lines() {
        let mut row = div()
            .font(theme::ui_font())
            .text_size(helper_size)
            .line_height(helper_size * 1.5)
            .text_color(theme.muted());
        row = if line.is_empty() {
            row.h(px(8.))
        } else {
            row.child(line.to_string())
        };
        box_ = box_.child(row);
    }
    box_
}

#[cfg(test)]
mod tests {
    use crate::app::{FlowyApp, Screen, Section, SessionStore, state};
    use flowy_ui::{MODAL_VIEWPORT_INSET, ModalSize};
    use gpui::{
        AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext,
        VisualTestContext, Window, WindowBounds, WindowOptions, px, size,
    };
    use gpui_kit::test::TestQueryExt as _;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_root(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "flowy-more-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn open_sized_app(
        cx: &TestAppContext,
        root: &std::path::Path,
        width: f32,
        height: f32,
    ) -> (Entity<FlowyApp>, VisualTestContext) {
        let mut view_slot = None;
        let mut window_slot = None;
        let root = root.to_path_buf();
        cx.update(|cx| {
            let bounds =
                Bounds::centered(None, size(px(width), px(height)), cx);
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    |window, cx| {
                        let entity = cx.new(|cx| {
                            FlowyApp::new(
                                SessionStore::new(root),
                                false,
                                window,
                                cx,
                            )
                        });
                        view_slot = Some(entity.clone());
                        entity
                    },
                )
                .expect("test window opened");
            window_slot = Some(handle);
        });
        let view = view_slot.expect("app entity");
        let handle = window_slot.expect("window handle");
        let vcx = VisualTestContext::from_window(handle.into(), cx);
        (view, vcx)
    }

    fn settle_frames(vcx: &mut VisualTestContext) {
        for _ in 0..80 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let callbacks = vcx.update(Window::simulate_next_frame);
            vcx.run_until_parked();
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            if callbacks == 0 {
                break;
            }
        }
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn assert_medium_modal(
        panel: Bounds<Pixels>,
        vp: gpui::Size<Pixels>,
        context: &str,
    ) {
        assert!(
            panel.left() >= MODAL_VIEWPORT_INSET - px(0.5)
                && panel.right() <= vp.width - MODAL_VIEWPORT_INSET + px(0.5)
                && panel.top() >= MODAL_VIEWPORT_INSET - px(0.5)
                && panel.bottom() <= vp.height - MODAL_VIEWPORT_INSET + px(0.5),
            "{context}: violates 24px inset: {panel:?} vs {vp:?}"
        );
        assert!(
            (panel.center().x - vp.width / 2.).abs() <= px(1.)
                && (panel.center().y - vp.height / 2.).abs() <= px(1.),
            "{context}: not centered: {panel:?} vs {vp:?}"
        );
        assert!(
            (panel.size.width - ModalSize::Medium.max_width()).abs() <= px(1.),
            "{context}: expected Medium 640px, got {:?}",
            panel.size.width
        );
    }

    #[gpui::test]
    fn personalization_canvas_pure_flex_and_more_dialogs_use_medium_modal_shell(
        cx: &TestAppContext,
    ) {
        let root = test_root("flex-and-modals");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (
            nickname_label,
            occupation_label,
            import_card_label,
            cancel_label,
            import_action_label,
            save_label,
        ) = app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.section = Section::More;
            cx.notify();
            (
                app.t("more.nickname"),
                app.t("more.occupation"),
                app.t("more.import_card"),
                app.t("more.cancel"),
                app.t("more.import_action"),
                app.t("more.save"),
            )
        });
        settle_frames(&mut vcx);

        let vp = vcx.update(|window, _| window.viewport_size());
        let (nick, occ, card) = vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .unwrap_or_else(|| panic!("missing {label:?}"))
                    .bounds()
            };
            (
                find(&nickname_label),
                find(&occupation_label),
                find(&import_card_label),
            )
        });
        assert!(nick.right() <= vp.width && occ.right() <= vp.width);
        assert!(
            (nick.top() - occ.top()).abs() <= px(1.),
            "wide viewport keeps nickname & occupation on one flex row: {nick:?} vs {occ:?}"
        );

        vcx.simulate_click(card.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, _| app.active_dialog),
            state::ActiveDialog::Import
        );
        let import_bounds = vcx
            .debug_bounds("import-memory-dialog-bounds")
            .expect("import modal bounds");
        assert_medium_modal(import_bounds, vp, "import-dialog");

        let (cancel_b, import_b) = vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .expect("footer button visible")
                    .bounds()
            };
            (find(&cancel_label), find(&import_action_label))
        });
        assert!(
            cancel_b.right() < import_b.left(),
            "alternative cancel must sit left of primary action: {cancel_b:?} vs {import_b:?}"
        );

        app.update(&mut vcx, |app, cx| {
            app.open_knowledge_dialog(cx);
        });
        settle_frames(&mut vcx);
        let knowledge_bounds = vcx
            .debug_bounds("add-knowledge-dialog-bounds")
            .expect("knowledge modal bounds");
        assert_medium_modal(knowledge_bounds, vp, "knowledge-dialog");

        let (cancel_k, save_k) = vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .expect("knowledge footer button visible")
                    .bounds()
            };
            (find(&cancel_label), find(&save_label))
        });
        assert!(
            cancel_k.right() < save_k.left(),
            "alternative cancel must sit left of primary save: {cancel_k:?} vs {save_k:?}"
        );

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn personalization_identity_wraps_cleanly_in_narrow_stage(
        cx: &TestAppContext,
    ) {
        let root = test_root("narrow-wrap");
        let (app, mut vcx) = open_sized_app(cx, &root, 680., 640.);
        let (nickname_label, occupation_label) =
            app.update(&mut vcx, |app, cx| {
                app.screen = Screen::Main;
                app.section = Section::More;
                app.dock_visible = true;
                cx.notify();
                (app.t("more.nickname"), app.t("more.occupation"))
            });
        settle_frames(&mut vcx);

        let vp = vcx.update(|window, _| window.viewport_size());
        let (nick, occ) = vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .unwrap_or_else(|| panic!("missing {label:?}"))
                    .bounds()
            };
            (find(&nickname_label), find(&occupation_label))
        });
        assert!(
            occ.top() > nick.bottom(),
            "narrow stage must wrap occupation below nickname: {nick:?} vs {occ:?}"
        );
        assert!(nick.right() <= vp.width && occ.right() <= vp.width);

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
