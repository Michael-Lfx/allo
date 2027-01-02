//! Keep native paths on the host side of the window boundary.
use super::{Host, MAIN};
use std::path::PathBuf;
use tauri::{
    AppHandle, DragDropEvent, Emitter, EventLoopMessage, Manager, Runtime,
    WebviewWindow,
};
use tauri_runtime_wry::{
    Context, EventLoopIterationContext, Message, Plugin, PluginBuilder,
    SynthesizedWindowEvent, WebContextStore, WindowsStore,
    tao::{
        event::Event,
        event_loop::{ControlFlow, EventLoopProxy, EventLoopWindowTarget},
    },
};

type Selection = Result<Vec<PathBuf>, &'static str>;

pub(super) fn confirm_command<R: Runtime>(
    app: &AppHandle<R>,
    epoch: &str,
    label: &str,
    command: &str,
) -> Option<bool> {
    let window = app.get_webview_window(MAIN)?;
    let state = app.state::<Host>();
    let _dialog = state.dialog.try_lock().ok()?;
    if !window.is_focused().ok()?
        || state.ipc.selection_epoch()?.as_str() != epoch
    {
        return None;
    }
    let prompt = format!(
        "允许这一次本机只读检查吗？\n{label}\n\n{command}\n\n仅处理指定的工作文件、记忆文本或本机时间。不会修改原件，检查结果会发回模型。"
    );
    let choice = rfd::MessageDialog::new()
        .set_parent(&window)
        .set_title("Flowy · 本机检查")
        .set_description(prompt)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    Some(
        choice == rfd::MessageDialogResult::Yes
            && state.ipc.selection_epoch()?.as_str() == epoch,
    )
}

pub(super) fn confirm_watch<R: Runtime>(
    app: &AppHandle<R>,
    epoch: &str,
    label: &str,
    details: &str,
) -> Option<bool> {
    let window = app.get_webview_window(MAIN)?;
    let state = app.state::<Host>();
    let _dialog = state.dialog.try_lock().ok()?;
    if !window.is_focused().ok()?
        || state.ipc.selection_epoch()?.as_str() != epoch
        || details.chars().count() > 1000
        || details.chars().any(
            |c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'),
        )
    {
        return None;
    }
    let text = format!(
        "允许在本次登录期间自动复查吗？\n{label}\n\n每次复查会发送相关会话内容给模型，按实际用量扣除当前账号积分，可能多次请求。含 every 的计划会重复扣费，直至取消或退出。此次授权不含对外操作。\n\n以下为模型提出的复查条件和内容\n{details}"
    );
    let choice = rfd::MessageDialog::new()
        .set_parent(&window)
        .set_title("Flowy · 付费复查授权")
        .set_level(rfd::MessageLevel::Warning)
        .set_description(text)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show();
    Some(
        choice == rfd::MessageDialogResult::Yes
            && state.ipc.selection_epoch()?.as_str() == epoch,
    )
}

pub(super) fn task_project<R: Runtime>(
    app: &AppHandle<R>,
    epoch: &str,
    folder: &str,
    expected: Option<&std::path::Path>,
    task: &str,
    revision: u64,
) -> Option<PathBuf> {
    let window = app.get_webview_window(MAIN)?;
    let state = app.state::<Host>();
    let _dialog = state.dialog.try_lock().ok()?;
    if !window.is_focused().ok()?
        || state.ipc.selection_epoch()?.as_str() != epoch
    {
        return None;
    }
    let mut picker = rfd::FileDialog::new().set_parent(&window);
    if let Some(project) = expected {
        picker = picker.set_directory(project);
    }
    let selected = picker
        .set_title(format!(
            "Flowy · 任务 {task} 第 {revision} 版 · 只读「{folder}」内的文本文件，内容可发送给模型"
        ))
        .pick_folder()?;
    (selected.file_name()?.to_str()? == folder.rsplit('/').next()?
        && state.ipc.selection_epoch()?.as_str() == epoch)
        .then_some(selected)
}

pub(super) fn task_file<R: Runtime>(
    app: &AppHandle<R>,
    epoch: &str,
    folder: &str,
    name: &str,
    desktop: bool,
) -> Option<PathBuf> {
    let window = app.get_webview_window(MAIN)?;
    let state = app.state::<Host>();
    let _dialog = state.dialog.try_lock().ok()?;
    if !window.is_focused().ok()?
        || state.ipc.selection_epoch()?.as_str() != epoch
    {
        return None;
    }
    let title = format!("Flowy · 仅为本任务读取「{folder}」中的「{name}」");
    let selected = rfd::FileDialog::new()
        .set_parent(&window)
        .set_title(title)
        .add_filter("文本", &["md", "txt"])
        .pick_file()?;
    if desktop
        && selected.parent()? != app.path().desktop_dir().ok()?.join(folder)
    {
        return None;
    }
    (state.ipc.selection_epoch()?.as_str() == epoch).then_some(selected)
}

fn choose(
    source: &str,
    active: impl Fn() -> bool,
    picker: impl FnOnce() -> Option<Vec<PathBuf>>,
    confirm: impl FnOnce() -> bool,
    paste: impl FnOnce() -> Selection,
) -> Selection {
    if !active() {
        return Err("inactive window");
    }
    match source {
        "picker" => Ok(picker().unwrap_or_default()),
        "paste" if !confirm() => Ok(Vec::new()),
        "paste" if active() => paste(),
        _ => Err("selection unavailable"),
    }
}

pub(super) fn select<R: Runtime>(
    window: &WebviewWindow<R>,
    epoch: Option<&str>,
    source: &str,
) -> Selection {
    let host = window.state::<Host>();
    let _dialog = host.dialog.try_lock().map_err(|_| "dialog busy")?;
    choose(
        source,
        || {
            window.label() == MAIN
                && epoch.is_some()
                && host.ipc.selection_epoch().as_deref() == epoch
                && window.is_focused().unwrap_or(false)
        },
        || {
            rfd::FileDialog::new()
                .set_parent(window)
                .set_title("Flowy · 选择文件")
                .pick_files()
        },
        || {
            rfd::MessageDialog::new()
                .set_parent(window)
                .set_title("Flowy · 粘贴文件")
                .set_description(
                    "允许 Flowy 读取剪贴板中的文件并将它们加入草稿吗？",
                )
                .set_buttons(rfd::MessageButtons::YesNo)
                .show()
                == rfd::MessageDialogResult::Yes
        },
        || {
            use clipboard_win::{
                Clipboard,
                formats::{FileList, Format},
            };
            let _guard =
                Clipboard::new_attempts(10).map_err(|_| "clipboard busy")?;
            if !FileList.is_format_avail() {
                return Ok(Vec::new());
            }
            clipboard_win::get(FileList).map_err(|_| "clipboard unavailable")
        },
    )
}

pub(super) fn begin_drop<R: Runtime>(
    app: &AppHandle<R>,
    epoch: &str,
    position: tauri::PhysicalPosition<f64>,
) -> Option<String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if app.state::<Host>().ipc.selection_epoch().as_deref() != Some(epoch) {
        return None;
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
    let event = serde_json::json!({
        "v": 1, "epoch": epoch, "dropId": id, "selections": [],
        "position": {"x": position.x, "y": position.y}
    });
    app.emit_to(MAIN, "pa-selected", event).ok()?;
    Some(id)
}

pub(super) async fn send_drop<R: Runtime>(
    app: &AppHandle<R>,
    epoch: String,
    paths: Vec<PathBuf>,
    drop_id: String,
) {
    let host = app.state::<Host>();
    let Some(mut event) = host.ipc.dropped(epoch.clone(), paths).await else {
        return;
    };
    event["dropId"] = drop_id.into();
    // Destruction and reopening reuse the label. Recheck on the same thread
    // as the window lifecycle instead of targeting a replacement by name.
    let target = app.clone();
    let _ = app.run_on_main_thread(move || {
        if target.get_webview_window(MAIN).is_some()
            && target.state::<Host>().ipc.selection_epoch() == Some(epoch)
        {
            let _ = target.emit_to(MAIN, "pa-selected", event);
        }
    });
}

// In the pinned runtime, a WebviewWindow receives SynthesizedWindowEvent.
// Returning true *before* Tauri dispatch prevents both the automatic file
// scope grant and the raw drag-enter/drop events sent to web listeners.
type NativeMessage = Message<EventLoopMessage>;
fn intercept(
    event: &Event<'_, NativeMessage>,
    windows: &WindowsStore,
    on_drop: impl FnOnce(&[PathBuf], tauri::PhysicalPosition<f64>),
) -> bool {
    match event {
        Event::UserEvent(Message::SynthesizedWindowEvent(
            id,
            SynthesizedWindowEvent::DragDrop(event),
        )) => {
            if let DragDropEvent::Drop { paths, position } = event
                && let Ok(windows) = windows.0.try_borrow()
                && windows.get(id).is_some_and(|window| window.label() == MAIN)
            {
                on_drop(paths, *position);
            }
            true
        }
        // Child webviews are not authorized. These events are exclusively
        // drag/drop in this runtime version.
        Event::UserEvent(Message::WebviewEvent(..)) => true,
        _ => false,
    }
}

pub(super) struct NativeDrop(pub(super) AppHandle);

impl PluginBuilder<EventLoopMessage> for NativeDrop {
    type Plugin = Self;
    fn build(self, _: Context<EventLoopMessage>) -> Self {
        self
    }
}

impl Plugin<EventLoopMessage> for NativeDrop {
    fn on_event(
        &mut self,
        event: &Event<'_, NativeMessage>,
        _: &EventLoopWindowTarget<NativeMessage>,
        _: &EventLoopProxy<NativeMessage>,
        _: &mut ControlFlow,
        context: EventLoopIterationContext<'_, EventLoopMessage>,
        _: &WebContextStore,
    ) -> bool {
        intercept(event, context.windows, |paths, position| {
            if let Some(epoch) = self.0.state::<Host>().ipc.selection_epoch()
                && let Some(id) = begin_drop(&self.0, &epoch, position)
            {
                let app = self.0.clone();
                let paths = paths.to_vec();
                tauri::async_runtime::spawn(async move {
                    send_drop(&app, epoch, paths, id).await;
                });
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_requires_confirmation_and_the_same_active_view() {
        let forbidden = || panic!("must not read clipboard");
        assert!(
            choose(
                "paste",
                || false,
                || unreachable!(),
                || unreachable!(),
                forbidden
            )
            .is_err()
        );
        assert!(
            choose("paste", || true, || unreachable!(), || false, forbidden)
                .unwrap()
                .is_empty()
        );
        let active = std::cell::Cell::new(true);
        assert!(
            choose(
                "paste",
                || active.get(),
                || unreachable!(),
                || {
                    active.set(false);
                    true
                },
                forbidden
            )
            .is_err()
        );
        let files = vec![PathBuf::from("one"), PathBuf::from("two")];
        assert_eq!(
            choose(
                "paste",
                || true,
                || unreachable!(),
                || true,
                || Ok(files.clone())
            )
            .unwrap(),
            files
        );
        assert_eq!(
            choose(
                "picker",
                || true,
                || Some(files.clone()),
                || unreachable!(),
                forbidden
            )
            .unwrap(),
            files
        );
        assert!(
            choose("picker", || true, || None, || unreachable!(), forbidden)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn unowned_drag_events_never_reach_tauri_or_selection() {
        let windows = WindowsStore(Default::default());
        let paths = vec![PathBuf::from("private.txt")];
        let position = tauri::PhysicalPosition::new(1.0, 2.0);
        for drag in [
            DragDropEvent::Enter {
                paths: paths.clone(),
                position,
            },
            DragDropEvent::Over { position },
            DragDropEvent::Drop { paths, position },
            DragDropEvent::Leave,
        ] {
            let event = Event::UserEvent(Message::SynthesizedWindowEvent(
                1.into(),
                SynthesizedWindowEvent::DragDrop(drag),
            ));
            assert!(intercept(&event, &windows, |_, _| panic!("stale window")));
        }
        let focus = Event::UserEvent(Message::SynthesizedWindowEvent(
            1.into(),
            SynthesizedWindowEvent::Focused(true),
        ));
        assert!(!intercept(&focus, &windows, |_, _| unreachable!()));
    }
}
