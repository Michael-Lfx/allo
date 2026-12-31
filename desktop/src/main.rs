#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    fs::{File, OpenOptions},
    io,
    path::PathBuf,
    process::ExitCode,
    sync::Mutex,
};

use flowy_pa_client::ipc::PaIpc;
use flowy_platform::{fs, persistence::ensure_no_symlink_components};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tauri::{
    AppHandle, Builder, Emitter, Manager, RunEvent, Runtime, State,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    webview::NewWindowResponse,
};
use tokio::sync::broadcast::error::RecvError;

#[cfg(windows)]
mod files;
#[cfg(windows)]
mod notifications;

const MAIN: &str = "main";
const TRAY: &str = "flowy";

struct Host {
    ipc: PaIpc,
    webview_dir: PathBuf,
    opening: Mutex<()>,
    #[cfg(windows)]
    dialog: Mutex<()>,
    _owner: File,
}

impl Host {
    fn open(root: PathBuf) -> io::Result<Self> {
        let webview_dir = root.join("webview");
        let path = root.join("desktop.lock");
        ensure_no_symlink_components(&path)?;
        fs::create_dir_all_private(&root)?;
        let owner = fs::open_with(
            &path,
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false),
        )?;
        owner.try_lock()?;
        Ok(Self {
            ipc: PaIpc::new(root),
            webview_dir,
            opening: Mutex::new(()),
            #[cfg(windows)]
            dialog: Mutex::new(()),
            _owner: owner,
        })
    }
}

#[tauri::command]
async fn pa_upload_select<R: Runtime>(
    host: State<'_, Host>,
    window: WebviewWindow<R>,
    request: Value,
) -> Result<Value, String> {
    #[cfg(windows)]
    let choose = {
        let epoch = request["epoch"].as_str().map(str::to_owned);
        move |source: &str| files::select(&window, epoch.as_deref(), source)
    };
    #[cfg(not(windows))]
    let choose = move |_: &str| {
        let _ = &window;
        Err("native selection unavailable")
    };
    host.ipc.pa_upload_select(request, choose).await
}

macro_rules! register {
    ($select:ident; $($name:ident),+ $(,)?) => {
        $(
            #[tauri::command]
            async fn $name(
                host: State<'_, Host>,
                request: Value,
            ) -> Result<Value, String> {
                host.ipc.$name(request).await
            }
        )+

        #[cfg(test)]
        const REGISTERED: &[&str] = &[stringify!($select),$(stringify!($name)),+];

        fn commands<R: Runtime>(builder: Builder<R>) -> Builder<R> {
            builder.invoke_handler(tauri::generate_handler![$select,$($name),+])
        }
    }
}

register!(pa_upload_select;
    pa_session_get,
    pa_login_begin,
    pa_login_finish,
    pa_logout,
    pa_capabilities_get,
    pa_usage_get,
    pa_snapshot_get,
    pa_input_submit,
    pa_input_get,
    pa_messages_get,
    pa_upload_accept,
    pa_upload_get,
    pa_upload_cancel,
    pa_upload_open,
    pa_library_get,
    pa_asset_open,
    pa_schedules_get,
    pa_schedule_save,
    pa_brief_settings_get,
    pa_brief_settings_save,
    pa_brief_generate,
    pa_brief_get,
    pa_brief_history,
);

fn open_main<R: Runtime>(
    app: &AppHandle<R>,
) -> tauri::Result<WebviewWindow<R>> {
    let host = app.state::<Host>();
    let _opening = host
        .opening
        .lock()
        .map_err(|_| io::Error::other("Window unavailable"))?;
    if let Some(window) = app.get_webview_window(MAIN) {
        window.unminimize()?;
        window.show()?;
        window.set_focus()?;
        return Ok(window);
    }

    ensure_no_symlink_components(&host.webview_dir)?;
    let mut events = host.ipc.subscribe();
    let window = WebviewWindowBuilder::new(app, MAIN, Default::default())
        .title("Flowy")
        .inner_size(1120.0, 760.0)
        .data_directory(host.webview_dir.clone())
        .devtools(false)
        .on_navigation(|url| {
            let local = if cfg!(windows) {
                url.scheme() == "http" && url.authority() == "tauri.localhost"
            } else {
                url.scheme() == "tauri" && url.authority() == "localhost"
            };
            local && matches!(url.path(), "/" | "/index.html")
        })
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_download(|_, _| false);
    #[cfg(not(windows))]
    let window = window.disable_drag_drop_handler();
    let window = window.build()?;

    let target = app.clone();
    let subscription = tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    let _ = target.emit_to(MAIN, "pa-changed", event);
                }
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });
    let app = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            subscription.abort();
            app.state::<Host>().ipc.window_closed();
        }
    });
    Ok(window)
}

fn wake<R: Runtime>(app: &AppHandle<R>) {
    // A second process can arrive before setup has opened the first window.
    if app.get_webview_window(MAIN).is_none() && app.tray_by_id(TRAY).is_none()
    {
        return;
    }
    // WebView2 creation must not block the native event callback.
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if open_main(&app).is_err() {
            eprintln!("Could not reopen Flowy");
        }
    });
}

fn install_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let icon = app
        .default_window_icon()
        .ok_or_else(|| io::Error::other("Missing icon"))?;
    let show = MenuItem::with_id(
        app,
        "open",
        "打开 Flowy / Open",
        true,
        None::<&str>,
    )?;
    let quit =
        MenuItem::with_id(app, "quit", "退出 / Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    TrayIconBuilder::with_id(TRAY)
        .icon(icon.clone())
        .tooltip("Flowy")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => wake(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                wake(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

fn report_assets<R: Runtime>(context: &tauri::Context<R>) -> Option<Value> {
    let mut assets = std::collections::BTreeMap::new();
    let mut entry = None;
    // iter() exposes compressed bytes. get() returns the actual embedded file.
    for (path, _) in context.assets().iter() {
        let name = path.trim_start_matches('/');
        let bytes = context.assets().get(&name.into())?;
        if name == "index.html" {
            entry = Some(std::str::from_utf8(&bytes).ok()?.to_owned());
        }
        assets.insert(name.to_owned(), format!("{:x}", Sha256::digest(&bytes)));
    }
    Some(json!({
        "identifier": context.config().identifier,
        "icon": context.default_window_icon().is_some(),
        "frontend": entry.as_ref().is_some_and(|html| !html.is_empty()),
        "assets": assets,
        "entry": entry,
    }))
}

fn main() -> ExitCode {
    let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--check-host")
    {
        let Some(report) = report_assets(&context) else {
            return ExitCode::FAILURE;
        };
        println!("{report}");
        return ExitCode::SUCCESS;
    }
    if context
        .assets()
        .get(&"index.html".into())
        .is_none_or(|html| html.is_empty())
    {
        eprintln!("Flowy web assets unavailable");
        return ExitCode::from(2);
    }
    let builder = Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| wake(app)))
        .setup(|app| {
            open_main(app.handle())?;
            if install_tray(app.handle()).is_err() {
                eprintln!("Flowy tray unavailable");
            }
            Ok(())
        });
    let Ok(app) = commands(builder).build(context) else {
        return ExitCode::FAILURE;
    };
    // The single-instance plugin runs before touching this user's workspace.
    let Ok(root) = app.path().app_local_data_dir() else {
        return ExitCode::FAILURE;
    };
    let Ok(host) = Host::open(root) else {
        eprintln!("Flowy workspace unavailable");
        return ExitCode::FAILURE;
    };
    #[cfg(windows)]
    let desktop = std::sync::Arc::new(app.handle().clone());
    #[cfg(windows)]
    {
        let owner = std::sync::Arc::downgrade(&desktop);
        if let Some(path) = std::env::var_os("FLOWY_PA_BASH") {
            let command = std::sync::Arc::downgrade(&desktop);
            if !host.ipc.on_local_command(
                path.into(),
                move |epoch, label, cmd| {
                    command.upgrade().is_some_and(|app| {
                        files::confirm_command(app.as_ref(), epoch, label, cmd)
                            == Some(true)
                    })
                },
            ) {
                eprintln!("Flowy local checks unavailable");
            }
        }
        let checks = std::sync::Arc::downgrade(&desktop);
        if !host.ipc.on_watch_confirm(move |epoch, label, details| {
            checks.upgrade().is_some_and(|app| {
                files::confirm_watch(app.as_ref(), epoch, label, details)
                    == Some(true)
            })
        }) {
            return ExitCode::FAILURE;
        }
        let projects = std::sync::Arc::downgrade(&desktop);
        if !host.ipc.on_task_project(
            move |epoch, folder, expected, task, revision| {
                files::task_project(
                    projects.upgrade()?.as_ref(),
                    epoch,
                    folder,
                    expected,
                    task,
                    revision,
                )
            },
        ) {
            return ExitCode::FAILURE;
        }
        if !host.ipc.on_task_file(move |epoch, folder, name, desktop| {
            files::task_file(
                owner.upgrade()?.as_ref(),
                epoch,
                folder,
                name,
                desktop,
            )
        }) {
            return ExitCode::FAILURE;
        }
        let handle = std::sync::Arc::downgrade(&desktop);
        if !host
            .ipc
            .on_notification(move |_| notifications::send(&handle))
        {
            return ExitCode::FAILURE;
        }
    }
    app.manage(host);
    #[cfg(windows)]
    let mut app = app;
    #[cfg(windows)]
    app.wry_plugin(files::NativeDrop(app.handle().clone()));
    app.run(|app, event| {
        // Destroy the closed webview. A new one starts behind the session gate.
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = event
            && app.tray_by_id(TRAY).is_some()
        {
            api.prevent_exit();
        }
    });
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests;
