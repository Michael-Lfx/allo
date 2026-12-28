//! Conversation and read-only previews. Only posted replies own file links.
use crate::{Client, Update};
use flowy_i18n::I18n;
use flowy_pa_harness::{Asset, Message, Snapshot, Task};
use flowy_ui::{
    Button, TextField, prelude::*, scroll_area, ui_font_for_locale,
};
use gpui::{
    Entity, Focusable, Role, ScrollHandle, SharedString, Window, div,
    prelude::*, px,
};
use gpui_kit::base::{
    TestSupportExt as _,
    input::{InputEvent, InputState},
};
use std::{collections::HashMap, time::Duration};

const POLL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub struct AccountClosed;
impl gpui::EventEmitter<AccountClosed> for PaWindow {}

pub struct PaWindow {
    client: Client,
    strings: I18n,
    prompt: Entity<InputState>,
    submitted: Option<String>,
    acknowledged: bool,
    snapshot: Snapshot,
    feed: ScrollHandle,
    opening: Option<u64>,
    reader: Option<(String, SharedString)>,
    error: Option<String>,
    _input_events: gpui::Subscription,
    _updates: gpui::Task<()>,
}

impl std::fmt::Debug for PaWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PaWindow").finish_non_exhaustive()
    }
}

impl PaWindow {
    pub fn new(
        client: Client,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let prompt = cx.new(|cx| InputState::new(window, cx));
        window.focus(&prompt.read(cx).focus_handle(cx), cx);
        let events = cx.subscribe(
            &prompt,
            |view: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.send(cx);
                }
            },
        );
        let updates = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if weak.update(cx, Self::poll).is_err() {
                    break;
                }
            }
        });
        Self {
            client,
            strings: I18n::embedded("Flowy"),
            prompt,
            submitted: None,
            acknowledged: false,
            snapshot: Snapshot {
                messages: vec![],
                tasks: vec![],
            },
            feed: ScrollHandle::new(),
            opening: None,
            reader: None,
            error: None,
            _input_events: events,
            _updates: updates,
        }
    }

    fn send(&mut self, cx: &mut Context<'_, Self>) {
        let text = self.prompt.read(cx).value().to_string();
        if text.trim().is_empty() || self.submitted.is_some() {
            return;
        }
        self.error = None;
        if self.client.submit(text.clone()) {
            self.submitted = Some(text);
        } else {
            self.error = Some(self.strings.t("auto.failed"));
        }
        cx.notify();
    }

    fn poll(&mut self, cx: &mut Context<'_, Self>) {
        while let Some(update) = self.client.poll() {
            match update {
                Update::Snapshot(snapshot) => {
                    if self.feed.max_offset().y + self.feed.offset().y <= px(1.)
                    {
                        self.feed.scroll_to_bottom();
                    }
                    self.snapshot = snapshot;
                }
                Update::File { title, text } => {
                    if let Some(revision) = self.opening.take() {
                        self.reader = Some((
                            format!("{title} · v{revision}"),
                            text.into(),
                        ));
                    }
                }
                Update::Closed => {
                    self.snapshot.messages.clear();
                    self.snapshot.tasks.clear();
                    self.opening = None;
                    self.reader = None;
                    self.submitted = None;
                    self.error = None;
                    cx.emit(AccountClosed);
                }
                Update::Submitted(Ok(_)) => self.acknowledged = true,
                Update::Submitted(Err(error)) => {
                    self.submitted = None;
                    self.error = Some(error);
                }
                Update::FileError(error) => {
                    self.opening = None;
                    self.error = Some(error);
                }
            }
            cx.notify();
        }
    }

    fn status(&self, status: &str) -> String {
        let key = match status {
            "queued" => "chat.bg_work_queued",
            "running" => "chat.status_running",
            "pending_report" => "chat.status_verifying",
            "done" => "chat.status_completed",
            "stopped" => "chat.status_stopped",
            "failed" => "auto.failed",
            "interrupted" => "auto.interrupted",
            "incomplete" => "chat.status_partial",
            _ => "chat.status_needs_verification",
        };
        self.strings.t(key)
    }

    fn progress(&self, task: &Task) -> String {
        // A queued revision is not evidence the work chat has received it.
        let version = if task.received == task.revision {
            format!("v{}", task.revision)
        } else {
            format!("v{} → v{}", task.received, task.revision)
        };
        format!("{} · {version} · {}", task.title, self.status(&task.status))
    }

    fn attachment(
        &self,
        parent: &str,
        asset: &Asset,
        cx: &Context<'_, Self>,
    ) -> Button {
        let parent = parent.to_owned();
        let key = asset.id.clone();
        let revision = asset.revision;
        Button::new(
            format!("pa-file-{key}"),
            format!("{} · v{revision}", asset.name),
        )
        .disabled(self.opening.is_some())
        .on_click(cx.listener(move |view, _, _, cx| {
            if view.opening.is_none() {
                view.reader = None;
                view.error = None;
                if view.client.open(parent.clone(), key.clone()) {
                    view.opening = Some(revision);
                } else {
                    view.error = Some(view.strings.t("auto.failed"));
                }
                cx.notify();
            }
        }))
    }

    fn conversation(&self, cx: &Context<'_, Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let mut replies = HashMap::<&str, Vec<&Message>>::new();
        for message in &self.snapshot.messages {
            if let Some(parent) = message.reply_to.as_deref() {
                replies.entry(parent).or_default().push(message);
            }
        }
        let mut progress = HashMap::<&str, Vec<&Task>>::new();
        for task in &self.snapshot.tasks {
            if let Some(request) = task.requests.last() {
                progress.entry(&request.parent).or_default().push(task);
            }
        }
        let mut feed = v_flex().w_full().gap_5().py_3().px_4();
        for parent in self
            .snapshot
            .messages
            .iter()
            .filter(|m| m.reply_to.is_none())
        {
            let mut turn = v_flex().w_full().gap_2().flex_none().child(
                h_flex().justify_end().child(
                    div()
                        .id(parent.id.clone())
                        .role(Role::Paragraph)
                        .aria_label(parent.text.clone())
                        .min_w_0()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius_card())
                        .bg(theme.soft())
                        .child(parent.text.clone())
                        .test_support(),
                ),
            );
            // Concierge settlement and work completion are separate facts.
            if parent.status != "done" {
                turn = turn.child(
                    div()
                        .text_color(theme.muted())
                        .child(self.status(&parent.status)),
                );
            }
            for task in progress.remove(parent.id.as_str()).unwrap_or_default()
            {
                turn = turn.child(
                    div()
                        .text_size(theme.helper_size())
                        .text_color(theme.muted())
                        .child(self.progress(task)),
                );
            }
            for reply in replies.remove(parent.id.as_str()).unwrap_or_default()
            {
                turn = turn.child(div().child(reply.text.clone()));
                for asset in &reply.assets {
                    turn = turn.child(
                        h_flex().child(self.attachment(&parent.id, asset, cx)),
                    );
                }
            }
            feed = feed.child(turn);
        }
        if self.snapshot.messages.is_empty() {
            feed = feed.child(
                div()
                    .text_size(theme.page_title_size())
                    .child(self.strings.t("home.title")),
            );
        }
        scroll_area("pa-feed", &theme)
            .a11y_label(self.strings.t("a11y.scroll_chat_feed"))
            .track_scroll(&self.feed)
            .flex_1()
            .child(feed)
    }

    fn preview(
        &self,
        title: &str,
        text: &SharedString,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .border_l_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .p_3()
                    .child(div().flex_1().min_w_0().child(title.to_owned()))
                    .child(
                        Button::new("pa-close", self.strings.t("ui.close"))
                            .ghost()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.reader = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                scroll_area("pa-preview", &theme)
                    .a11y_label(self.strings.t("a11y.scroll_library_preview"))
                    .flex_1()
                    .child(
                        div()
                            .id("pa-text")
                            .role(Role::Document)
                            .aria_label(text.clone())
                            .px_4()
                            .pb_4()
                            .child(text.clone())
                            .test_support(),
                    ),
            )
    }
}

impl Render for PaWindow {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        if std::mem::take(&mut self.acknowledged)
            && let Some(sent) = self.submitted.take()
        {
            self.prompt.update(cx, |field, cx| {
                if field.value().as_str() == sent {
                    field.set_value("", window, cx);
                }
            });
            window.focus(&self.prompt.read(cx).focus_handle(cx), cx);
        }
        let theme = cx.theme();
        let placeholder = self.strings.t("chat.do_anything");
        let form = h_flex()
            .flex_none()
            .p_3()
            .gap_2()
            .child(
                TextField::new(
                    "pa-input",
                    placeholder.clone(),
                    self.prompt.clone(),
                )
                .placeholder(placeholder)
                .flex_1()
                .min_w_0(),
            )
            .child(
                Button::new("pa-send", self.strings.t("studio.send"))
                    .primary()
                    .on_click(cx.listener(|view, _, _, cx| view.send(cx))),
            );
        let chat = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.conversation(cx))
            .when_some(self.error.as_ref(), |chat, error| {
                chat.child(
                    div()
                        .px_3()
                        .text_color(theme.danger())
                        .child(error.clone()),
                )
            })
            .child(form);
        h_flex()
            .size_full()
            .font(ui_font_for_locale(self.strings.locale().code()))
            .text_size(theme.body_size())
            .line_height(theme.multiline_line_height())
            .text_color(theme.ink())
            .bg(theme.canvas())
            .child(chat)
            .when_some(self.reader.as_ref(), |row, (title, text)| {
                row.child(self.preview(title, text, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_pa_harness::Harness;
    use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};
    use gpui_kit::test::TestQueryExt;
    use std::time::Instant;

    fn visible(cx: &mut VisualTestContext, label: &str) -> Bounds<Pixels> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.executor().advance_clock(POLL);
            cx.run_until_parked();
            let found = cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .map(|item| item.bounds())
            });
            if let Some(bounds) = found {
                return bounds;
            }
            assert!(Instant::now() < deadline, "not visible: {label}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[gpui::test]
    fn original_messages_open_their_own_markdown_and_html(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("isolated account");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let (model, stream) = crate::fixture::sample();
        let harness = {
            let _guard = runtime.enter();
            Harness::open(dir.path(), "window-test", model, stream)
                .expect("local account")
        };
        let client = crate::client(harness, runtime.handle().clone());
        cx.on_quit(move || {
            runtime.shutdown_timeout(Duration::from_secs(1));
            drop(dir);
        });
        cx.update(gpui_kit::base::init);
        let (view, cx) =
            cx.add_window_view(|window, cx| PaWindow::new(client, window, cx));
        let send = cx.read_entity(&view, |v, _| v.strings.t("studio.send"));
        let first = "帮我整理SQLite调研文档";
        let second = "再写一份深圳攻略";
        for input in [first, second] {
            let button = visible(cx, &send);
            cx.simulate_input(input);
            cx.simulate_click(button.center(), Modifiers::none());
            visible(cx, input);
        }
        let a = visible(cx, "fts5.md · v1");
        let b = visible(cx, "shenzhen.html · v1");
        assert!(visible(cx, first).bottom() <= a.top());
        assert!(a.bottom() <= visible(cx, second).top());
        assert!(visible(cx, second).bottom() <= b.top());
        cx.simulate_click(b.center(), Modifiers::none());
        visible(cx, "深圳正文\n第三天盐田海鲜粥");
        let a = visible(cx, "fts5.md · v1");
        cx.simulate_click(a.center(), Modifiers::none());
        visible(cx, "# SQLite 正文");
        cx.update(|window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
    }
}
