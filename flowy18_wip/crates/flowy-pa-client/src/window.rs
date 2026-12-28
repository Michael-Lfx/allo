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
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, time::Duration};

const POLL: Duration = Duration::from_millis(100);

// A shortcut points at an existing posted reply. It never promotes a staged
// file, changes the parent of a delivery, or chooses between conflicting copies.
fn latest_revision<'a>(
    task: &Task,
    replies: &HashMap<&str, Vec<&'a Message>>,
) -> Option<(&'a str, &'a Asset)> {
    let parent = &task.requests.last()?.parent;
    if task.status != "done"
        || task.revision <= 1
        || task.received != task.revision
        || task.requests.first()?.parent != task.source
        || parent == &task.source
    {
        return None;
    }
    let mut matches = replies
        .get(parent.as_str())?
        .iter()
        .copied()
        .filter(|reply| reply.status == "sent")
        .flat_map(|reply| reply.assets.iter().map(move |asset| (reply, asset)))
        .filter(|(_, asset)| {
            (&asset.task, asset.revision) == (&task.id, task.revision)
        });
    let (reply, asset) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((reply.reply_to.as_deref()?, asset))
}

#[derive(Debug)]
pub struct AccountClosed;
impl gpui::EventEmitter<AccountClosed> for PaWindow {}

#[derive(Debug, serde::Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ReopenEvent {
    PreviewLoaded {
        parent: String,
        asset: String,
        revision: u64,
        shortcut: bool,
        preview_sha256: String,
    },
    PreviewClosed,
}
impl gpui::EventEmitter<ReopenEvent> for PaWindow {}

struct AccountView {
    client: Client,
    prompt: Entity<InputState>,
    _input_events: gpui::Subscription,
}

pub struct PaWindow {
    account: Option<AccountView>,
    focus: gpui::FocusHandle,
    standalone: bool,
    route_current: bool,
    pending_prompt: Option<String>,
    strings: I18n,
    submitted: Option<(uuid::Uuid, String)>,
    retry: Option<(uuid::Uuid, String)>,
    acknowledged: Option<String>,
    snapshot: Snapshot,
    feed: ScrollHandle,
    opening: Option<(u64, bool)>,
    reader: Option<(String, SharedString)>,
    error: Option<String>,
    observe: Option<Box<dyn Fn(Value)>>,
    _updates: gpui::Task<()>,
}

impl Focusable for PaWindow {
    fn focus_handle(&self, _: &gpui::App) -> gpui::FocusHandle {
        self.focus.clone()
    }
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
        let mut view = Self::new_embedded(client, window, cx);
        view.standalone = true;
        view.focus_prompt(window, cx);
        view
    }

    /// The host owns focus and keeps this entity alive across page switches.
    pub fn new_embedded(
        client: Client,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let prompt = cx.new(|cx| InputState::new(window, cx));
        let focus = prompt.focus_handle(cx);
        let events = cx.subscribe(
            &prompt,
            |view: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    view.send_prompt(cx);
                } else if matches!(event, InputEvent::Change) {
                    view.observe_input(cx);
                }
            },
        );
        let updates = cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if !matches!(weak.update(cx, Self::poll), Ok(true)) {
                    break;
                }
            }
        });
        Self {
            account: Some(AccountView {
                client,
                prompt,
                _input_events: events,
            }),
            focus,
            standalone: false,
            route_current: true,
            pending_prompt: None,
            strings: I18n::embedded("Flowy"),
            submitted: None,
            retry: None,
            acknowledged: None,
            snapshot: Snapshot {
                messages: vec![],
                tasks: vec![],
            },
            feed: ScrollHandle::new(),
            opening: None,
            reader: None,
            error: None,
            observe: None,
            _updates: updates,
        }
    }

    pub fn focus_prompt(&self, window: &mut Window, cx: &mut gpui::App) {
        if self.account.as_ref().is_some_and(|a| !a.client.read_only) {
            window.focus(&self.focus, cx);
        }
    }

    /// Called on sign-out, never on ordinary navigation. Discard the editor
    /// itself (including undo history) and stop accepting queued updates.
    pub fn disconnect(&mut self, cx: &mut Context<'_, Self>) {
        self.account = None;
        self.pending_prompt = None;
        self.acknowledged = None;
        self.snapshot.messages.clear();
        self.snapshot.tasks.clear();
        self.opening = None;
        self.reader = None;
        self.submitted = None;
        self.retry = None;
        self.error = None;
        self.observe = None;
        cx.notify();
    }

    /// Opt-in evidence for the isolated synthetic example. Observations never
    /// submit a prompt, open a document, or change the account's request cap.
    #[must_use]
    pub fn observe_synthetic(
        mut self,
        observe: impl Fn(Value) + 'static,
    ) -> Self {
        self.observe = Some(Box::new(observe));
        self
    }

    fn observe_input(&self, cx: &Context<'_, Self>) {
        if let (Some(record), Some(account)) = (&self.observe, &self.account) {
            let value = account.prompt.read(cx).value();
            record(json!({
                "event":"input","chars":value.chars().count(),
                "sha256":format!("{:x}", Sha256::digest(value.as_bytes()))
            }));
        }
    }

    pub fn prompt_is_empty(&self, cx: &gpui::App) -> bool {
        self.pending_prompt.is_none()
            && self
                .account
                .as_ref()
                .is_some_and(|a| a.prompt.read(cx).value().trim().is_empty())
    }

    pub fn fill_prompt(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if self.account.as_ref().is_some_and(|a| !a.client.read_only) {
            self.pending_prompt = Some(text.to_owned());
            cx.notify();
        }
    }

    pub const fn route_current(&self) -> bool {
        self.route_current
    }

    /// Already accepted tasks retain their binding. New messages must never
    /// travel through a route the user no longer has selected.
    pub fn set_route_current(
        &mut self,
        allowed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.route_current = allowed;
        cx.notify();
    }

    pub fn send_prompt(&mut self, cx: &mut Context<'_, Self>) {
        if !self.route_current {
            return;
        }
        let Some(account) =
            self.account.as_ref().filter(|a| !a.client.read_only)
        else {
            return;
        };
        if self.submitted.is_some()
            || (self.acknowledged.is_some() && self.pending_prompt.is_none())
        {
            return;
        }
        let text = self
            .pending_prompt
            .clone()
            .unwrap_or_else(|| account.prompt.read(cx).value().to_string());
        if text.trim().is_empty() {
            return;
        }
        self.error = None;
        let key = self
            .retry
            .take()
            .filter(|(_, prior)| *prior == text)
            .map_or_else(uuid::Uuid::now_v7, |(key, _)| key);
        if account.client.submit_once(key, text.clone()) {
            self.submitted = Some((key, text));
        } else {
            self.error = Some(self.strings.t("auto.failed"));
        }
        cx.notify();
    }

    // Settle transport while off-page. Only the editor update needs a Window.
    fn acknowledge(&mut self) {
        if let Some((_, text)) = self.submitted.take() {
            if self.pending_prompt.as_ref() == Some(&text) {
                self.pending_prompt = Some(String::new());
            }
            self.acknowledged = Some(text);
        }
    }

    fn poll(&mut self, cx: &mut Context<'_, Self>) -> bool {
        while let Some(account) = &self.account {
            let Some(update) = account.client.poll() else {
                break;
            };
            if let Some(record) = &self.observe {
                match &update {
                    Update::Snapshot(view) => record(json!({"view": view})),
                    Update::Submitted(Ok(id)) => record(json!({"accepted":id})),
                    Update::Submitted(Err(_)) => {
                        record(json!({"client_error":"submit"}));
                    }
                    Update::FileError(_) => {
                        record(json!({"client_error":"open"}));
                    }
                    Update::Closed => record(json!({"client_error":"closed"})),
                    Update::File { .. } => {}
                }
            }
            match update {
                Update::Snapshot(snapshot) => {
                    if !account.client.read_only
                        && self.feed.max_offset().y + self.feed.offset().y
                            <= px(1.)
                    {
                        self.feed.scroll_to_bottom();
                    }
                    if self.submitted.as_ref().is_some_and(|(key, text)| {
                        let id = key.to_string();
                        snapshot.messages.iter().any(|m| {
                            m.reply_to.is_none()
                                && m.id == id
                                && m.text == *text
                        })
                    }) {
                        self.acknowledge();
                    }
                    self.snapshot = snapshot;
                }
                Update::File {
                    title,
                    text,
                    parent,
                    asset,
                } => {
                    if let Some((revision, shortcut)) = self.opening.take() {
                        if account.client.read_only || self.observe.is_some() {
                            let event = ReopenEvent::PreviewLoaded {
                                parent,
                                asset,
                                revision,
                                shortcut,
                                preview_sha256: format!(
                                    "{:x}",
                                    Sha256::digest(text.as_bytes())
                                ),
                            };
                            if let Some(record) = &self.observe {
                                let mut result = json!(event);
                                result["title"] = json!(title);
                                result["preview"] = json!(text);
                                record(result);
                            }
                            if account.client.read_only {
                                cx.emit(event);
                            }
                        }
                        self.reader = Some((
                            format!("{title} · v{revision}"),
                            text.into(),
                        ));
                    }
                }
                Update::Closed => {
                    self.disconnect(cx);
                    cx.emit(AccountClosed);
                    return false;
                }
                Update::Submitted(Ok(id)) => {
                    if self
                        .submitted
                        .as_ref()
                        .is_some_and(|(key, _)| key.to_string() == id)
                    {
                        self.acknowledge();
                    }
                }
                Update::Submitted(Err(error)) => {
                    self.retry = self.submitted.take();
                    self.error = Some(error);
                }
                Update::FileError(error) => {
                    self.opening = None;
                    self.error = Some(error);
                }
            }
            cx.notify();
        }
        self.account.is_some()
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
        let state = format!(
            "{} · {version} · {}",
            task.title,
            self.status(&task.status)
        );
        if task.status == "running"
            && task.received == task.revision
            && let Some(note) = task.progress.as_deref()
        {
            let text = note
                .strip_prefix("plan_set: ")
                .or_else(|| note.strip_prefix("phase_done: "))
                .unwrap_or(note);
            let text: String = text.chars().take(300)
                .map(|ch| if ch.is_control() || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') { ' ' } else { ch })
                .collect();
            if !text.trim().is_empty() {
                return format!(
                    "{state}\n{} · {}",
                    self.strings.t("drawer.steps_summary_title"),
                    text.trim()
                );
            }
        }
        state
    }

    fn attachment(
        &self,
        parent: &str,
        asset: &Asset,
        shortcut: bool,
        cx: &Context<'_, Self>,
    ) -> Button {
        let parent = parent.to_owned();
        let key = asset.id.clone();
        let revision = asset.revision;
        let name = format!("{} · v{revision}", asset.name);
        let button = if shortcut {
            let action = self.strings.t("memory.conflict_load_latest");
            Button::new(
                format!("pa-latest-{key}"),
                format!("{action} · {name}"),
            )
            .ghost()
        } else {
            Button::new(format!("pa-file-{key}"), name)
        };
        button
            .disabled(self.opening.is_some())
            .on_click(cx.listener(move |view, _, _, cx| {
                if view.opening.is_none() {
                    view.reader = None;
                    view.error = None;
                    if view.account.as_ref().is_some_and(|a| {
                        a.client.open(parent.clone(), key.clone())
                    }) {
                        view.opening = Some((revision, shortcut));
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
            if message.reply_to.is_none() {
                replies.entry(&message.id).or_default();
            }
        }
        for message in &self.snapshot.messages {
            if let Some(parent) = message.reply_to.as_deref()
                && let Some(group) = replies.get_mut(parent)
            {
                group.push(message);
            }
        }
        let mut progress = HashMap::<&str, Vec<&Task>>::new();
        let mut shortcuts = HashMap::<&str, Vec<(&str, &Asset)>>::new();
        for task in &self.snapshot.tasks {
            progress.entry(&task.source).or_default().push(task);
            if let Some(request) = task.requests.last()
                && request.parent != task.source
            {
                progress.entry(&request.parent).or_default().push(task);
            }
            if let Some(link) = latest_revision(task, &replies) {
                shortcuts.entry(&task.source).or_default().push(link);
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
                let label = self.status(&parent.status);
                turn = turn.child(
                    div()
                        .id(format!("pa-parent-status-{}", parent.id))
                        .role(Role::Paragraph)
                        .aria_label(label.clone())
                        .text_color(theme.muted())
                        .child(label),
                );
            }
            for task in progress.remove(parent.id.as_str()).unwrap_or_default()
            {
                let label = self.progress(task);
                turn = turn.child(
                    div()
                        .id(format!("pa-status-{}-{}", task.id, parent.id))
                        .role(Role::Paragraph)
                        .aria_label(label.clone())
                        .text_size(theme.helper_size())
                        .text_color(theme.muted())
                        .child(label)
                        .test_support(),
                );
            }
            for (owner, asset) in
                shortcuts.remove(parent.id.as_str()).unwrap_or_default()
            {
                turn = turn.child(
                    h_flex().child(self.attachment(owner, asset, true, cx)),
                );
            }
            for reply in replies.remove(parent.id.as_str()).unwrap_or_default()
            {
                turn = turn.child(
                    div()
                        .id(reply.id.clone())
                        .role(Role::Paragraph)
                        .aria_label(reply.text.clone())
                        .child(reply.text.clone()),
                );
                for asset in &reply.assets {
                    turn =
                        turn.child(h_flex().child(
                            self.attachment(&parent.id, asset, false, cx),
                        ));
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
                            .a11y_label(format!(
                                "{} · {title}",
                                self.strings.t("ui.close")
                            ))
                            .ghost()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.reader = None;
                                if view
                                    .account
                                    .as_ref()
                                    .is_some_and(|a| a.client.read_only)
                                {
                                    cx.emit(ReopenEvent::PreviewClosed);
                                }
                                if let Some(record) = &view.observe {
                                    record(json!(ReopenEvent::PreviewClosed));
                                }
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
        let Some(account) = &self.account else {
            return div().size_full().into_any_element();
        };
        let receipt = self.acknowledged.take();
        if let Some(text) = self.pending_prompt.take() {
            account
                .prompt
                .update(cx, |field, cx| field.set_value(text, window, cx));
        } else if let Some(sent) = &receipt {
            account.prompt.update(cx, |field, cx| {
                if field.value().as_str() == sent.as_str() {
                    field.set_value("", window, cx);
                }
            });
        }
        if receipt.is_some() {
            self.observe_input(cx);
            if self.standalone {
                self.focus_prompt(window, cx);
            }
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
                    account.prompt.clone(),
                )
                .placeholder(placeholder)
                .flex_1()
                .min_w_0(),
            )
            .child(
                Button::new("pa-send", self.strings.t("studio.send"))
                    .primary()
                    .on_click(
                        cx.listener(|view, _, _, cx| view.send_prompt(cx)),
                    ),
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
            .when(!account.client.read_only && self.route_current, |chat| {
                chat.child(form)
            })
            .when(!self.route_current, |chat| {
                chat.child(self.strings.t("notice.model_unavailable"))
            });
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
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_pa_harness::Harness;
    use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext};
    use gpui_kit::test::TestQueryExt;
    use rpi_agent::{StreamFn, stream_fn};
    use rpi_ai::{
        AssistantMessage, AssistantMessageEvent, Content, DoneReason,
        Message as PiMessage, Model, UserContent,
        event_stream::create_assistant_message_event_stream,
    };
    use serde_json::{Value, json};
    use std::{sync::Arc, time::Instant};
    use tokio::sync::Notify;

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

    fn test_client(
        cx: &mut TestAppContext,
        model: Model,
        stream: StreamFn,
    ) -> Client {
        let dir = tempfile::tempdir().expect("isolated account");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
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
        client
    }

    fn open_window(
        cx: &mut TestAppContext,
        model: Model,
        stream: StreamFn,
    ) -> (Entity<PaWindow>, &mut VisualTestContext) {
        let client = test_client(cx, model, stream);
        cx.add_window_view(|window, cx| PaWindow::new(client, window, cx))
    }

    struct Pages {
        pa: Entity<PaWindow>,
        visible: bool,
        nav: gpui::FocusHandle,
    }

    impl Render for Pages {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div()
                .id("test-pages")
                .size_full()
                .track_focus(&self.nav)
                .when(self.visible, |page| page.child(self.pa.clone()))
        }
    }

    #[gpui::test]
    fn first_document_arrives_off_page_without_a_progress_prompt(
        cx: &mut TestAppContext,
    ) {
        let (model, base) = crate::fixture::sample();
        let release = Arc::new(Notify::new());
        let gate = release.clone();
        let stream = stream_fn(move |model, context, options| {
            let after_write = matches!(context.messages.last(),
                Some(PiMessage::ToolResult(t)) if t.tool_name == "write");
            let mut source = base(model, context, options);
            if !after_write {
                return source;
            }
            let gate = gate.clone();
            let (mut tx, stream) = create_assistant_message_event_stream();
            tokio::spawn(async move {
                gate.notified().await;
                while let Some(event) = source.next().await {
                    tx.push(event).await;
                }
            });
            stream
        });
        let client = test_client(cx, model, stream);
        let (pages, cx) = cx.add_window_view(|window, cx| {
            let nav = cx.focus_handle();
            window.focus(&nav, cx);
            let pa = cx.new(|cx| PaWindow::new_embedded(client, window, cx));
            assert!(nav.is_focused(window));
            Pages {
                pa,
                visible: true,
                nav,
            }
        });
        let view = cx.read_entity(&pages, |p, _| p.pa.clone());
        let prompt = "帮我整理SQLite调研文档";
        let file = "fts5.md · v1";
        visible(cx, "发送");
        cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.focus_prompt(window, cx);
                assert!(v.focus.is_focused(window));
                v.fill_prompt(prompt, cx);
                v.send_prompt(cx);
            });
            pages.update(cx, |p, cx| {
                p.visible = false;
                window.focus(&p.nav, cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(window.find_all_by_label("发送").is_empty());
        });
        release.notify_one();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !cx.read_entity(&view, |v, _| {
            v.snapshot.tasks.iter().any(|t| t.status == "done")
                && v.snapshot.messages.iter().any(|m| !m.assets.is_empty())
        }) {
            assert!(Instant::now() < deadline, "background delivery missing");
            cx.executor().advance_clock(POLL);
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.update(|window, cx| {
            assert!(window.find_all_by_label(file).is_empty());
            assert!(view.read(cx).submitted.is_none());
            pages.update(cx, |p, cx| {
                assert!(p.nav.is_focused(window));
                p.visible = true;
                cx.notify();
            });
        });
        let button = visible(cx, file);
        assert!(visible(cx, prompt).bottom() <= button.top());
        cx.update(|window, cx| assert!(pages.read(cx).nav.is_focused(window)));
        cx.simulate_click(button.center(), Modifiers::none());
        visible(cx, "# SQLite 正文");
        cx.update(|_, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(
                    v.snapshot
                        .messages
                        .iter()
                        .filter(|m| m.reply_to.is_none())
                        .count(),
                    1
                );
                assert!(
                    v.account
                        .as_ref()
                        .unwrap()
                        .prompt
                        .read(cx)
                        .value()
                        .is_empty()
                );
                v.fill_prompt("旧账号草稿", cx);
                v.disconnect(cx);
                v.fill_prompt("不能提交", cx);
                v.send_prompt(cx);
                assert!(v.account.is_none() && v.pending_prompt.is_none());
                assert!(v.submitted.is_none() && v.reader.is_none());
                assert!(
                    v.snapshot.messages.is_empty()
                        && v.snapshot.tasks.is_empty()
                );
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            for label in [file, prompt, "# SQLite 正文", "发送"] {
                assert!(window.find_all_by_label(label).is_empty());
            }
            window.remove_window();
        });
    }

    #[gpui::test]
    fn retry_of_uncertain_input_reuses_its_key_but_a_new_commission_does_not(
        cx: &mut TestAppContext,
    ) {
        let (model, stream) = crate::fixture::sample();
        let (view, cx) = open_window(cx, model, stream);
        let text = "帮我整理SQLite调研文档";
        let send = cx.read_entity(&view, |v, _| v.strings.t("studio.send"));
        let submit = |cx: &mut VisualTestContext| {
            let button = visible(cx, &send);
            cx.simulate_input(text);
            cx.simulate_click(button.center(), Modifiers::none());
        };
        submit(cx);
        visible(cx, "fts5.md · v1");
        let key =
            cx.read_entity(&view, |v, _| v.snapshot.tasks[0].source.clone());
        // The first request reached the store, but the caller retained only its original key.
        cx.update(|_, cx| {
            view.update(cx, |v, _| {
                v.retry =
                    Some((uuid::Uuid::parse_str(&key).unwrap(), text.into()));
            });
        });
        submit(cx);
        let deadline = Instant::now() + Duration::from_secs(5);
        while cx.read_entity(&view, |v, _| v.submitted.is_some()) {
            assert!(Instant::now() < deadline);
            cx.executor().advance_clock(POLL);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            std::thread::yield_now();
        }
        cx.read_entity(&view, |v, _| {
            assert_eq!(v.snapshot.tasks.len(), 1);
            assert_eq!(
                v.snapshot
                    .messages
                    .iter()
                    .filter(|m| m.reply_to.is_none())
                    .count(),
                1
            );
            assert!(v.retry.is_none());
        });
        submit(cx);
        while cx.read_entity(&view, |v, _| v.snapshot.tasks.len() < 2) {
            assert!(Instant::now() < deadline);
            cx.executor().advance_clock(POLL);
            cx.run_until_parked();
            std::thread::yield_now();
        }
        cx.read_entity(&view, |v, _| {
            assert_ne!(v.snapshot.tasks[1].source, key);
        });
        cx.update(|window, _| window.remove_window());
    }

    #[gpui::test]
    fn original_messages_open_their_own_markdown_and_html(
        cx: &mut TestAppContext,
    ) {
        let (model, stream) = crate::fixture::sample();
        let (view, cx) = open_window(cx, model, stream);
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

    const EDIT: &str = "只改深圳攻略第三天为潮汕砂锅粥";

    // Supply only model events. Resolve the task through chat_list, then
    // suspend the next tool call until the milestone is visible in GPUI.
    fn with_revision(base: StreamFn, release: Arc<Notify>) -> StreamFn {
        stream_fn(move |model, ctx, options| {
            let has = |name: &str| ctx.tools.iter().any(|t| t.name == name);
            let (name, args) = match ctx.messages.last() {
                Some(PiMessage::User(user)) if has("chat_start") => {
                    let text = match &user.content {
                        UserContent::Text(s) => s.clone(),
                        UserContent::Blocks(b) => Content::text_only(b, ""),
                    };
                    if text != EDIT {
                        return base(model, ctx, options);
                    }
                    ("chat_list", json!({}))
                }
                Some(PiMessage::ToolResult(t))
                    if t.tool_name == "chat_list" =>
                {
                    let tasks: Vec<Value> = serde_json::from_str(
                        &Content::text_only(&t.content, ""),
                    )
                    .expect("listed tasks");
                    let target = tasks
                        .iter()
                        .find(|t| t["title"] == "深圳")
                        .expect("existing Shenzhen task");
                    ("chat_send", json!({"task":target["id"],"message":EDIT}))
                }
                Some(PiMessage::ToolResult(t))
                    if t.tool_name == "chat_send" =>
                {
                    ("say", json!({"text":"改稿要求已转交。"}))
                }
                Some(PiMessage::User(_)) if has("read_previous") => (
                    "progress_report",
                    json!({"kind":"plan_set","text":"核对第三天行程"}),
                ),
                Some(PiMessage::ToolResult(t))
                    if t.tool_name == "progress_report" =>
                {
                    ("read_previous", json!({}))
                }
                Some(PiMessage::ToolResult(t))
                    if t.tool_name == "read_previous" =>
                {
                    let html = Content::text_only(&t.content, "")
                        .replace("盐田海鲜粥", "潮汕砂锅粥");
                    ("write", json!({"name":"shenzhen.html","content":html}))
                }
                _ => return base(model, ctx, options),
            };
            let mut message = AssistantMessage::empty(
                model.api.clone(),
                model.provider.clone(),
                model.id.clone(),
                0,
            );
            message.stop_reason = DoneReason::ToolUse.into();
            message.content.push(Content::tool_call(name, name, args));
            let (mut tx, stream) = create_assistant_message_event_stream();
            let resume = release.clone();
            tokio::spawn(async move {
                if name == "read_previous" {
                    resume.notified().await;
                }
                tx.push(AssistantMessageEvent::Start {
                    partial: Arc::new(message.clone()),
                })
                .await;
                tx.push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message,
                })
                .await;
            });
            stream
        })
    }

    #[gpui::test]
    fn original_request_can_open_a_delivered_revision_and_its_first_copy(
        cx: &mut TestAppContext,
    ) {
        let (model, base) = crate::fixture::sample();
        let release = Arc::new(Notify::new());
        let (view, cx) =
            open_window(cx, model, with_revision(base, release.clone()));
        let first = "帮我整理深圳攻略";
        let latest = "载入最新内容 · shenzhen.html · v2";
        for (input, expected) in [
            (first, "shenzhen.html · v1"),
            (EDIT, "深圳 · v2 · 进行中…\n执行进度摘要 · 核对第三天行程"),
        ] {
            let send = visible(cx, "发送");
            cx.simulate_input(input);
            cx.simulate_click(send.center(), Modifiers::none());
            visible(cx, expected);
        }
        cx.update(|window, _| {
            assert!(window.find_all_by_label(latest).is_empty());
            assert!(window.find_all_by_label("shenzhen.html · v2").is_empty());
        });
        release.notify_one();
        let shortcut = visible(cx, latest);
        assert!(visible(cx, first).bottom() <= shortcut.top());
        assert!(shortcut.bottom() <= visible(cx, EDIT).top());
        assert!(
            visible(cx, EDIT).bottom()
                <= visible(cx, "shenzhen.html · v2").top()
        );
        visible(cx, "深圳 · v2 · 任务已完成");
        cx.simulate_click(shortcut.center(), Modifiers::none());
        visible(cx, "深圳正文\n第三天潮汕砂锅粥");
        let old = visible(cx, "shenzhen.html · v1");
        cx.simulate_click(old.center(), Modifiers::none());
        visible(cx, "深圳正文\n第三天盐田海鲜粥");
        let current = visible(cx, "shenzhen.html · v2");
        cx.simulate_click(current.center(), Modifiers::none());
        visible(cx, "深圳正文\n第三天潮汕砂锅粥");
        cx.read_entity(&view, |window, _| {
            let snapshot = &window.snapshot;
            assert_eq!(snapshot.tasks.len(), 1);
            assert_eq!(snapshot.tasks[0].requests.len(), 2);
            assert_eq!(
                snapshot
                    .messages
                    .iter()
                    .map(|m| m.assets.len())
                    .sum::<usize>(),
                2,
                "the shortcut must not generate another attachment"
            );
        });
        cx.update(|window, _| window.remove_window());
        drop(view);
        cx.run_until_parked();
    }
}
