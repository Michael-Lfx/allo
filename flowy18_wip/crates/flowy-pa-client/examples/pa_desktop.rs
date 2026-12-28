//! Standalone preview, explicitly launched by the tester. Never auto-submit.
use flowy_pa_client::{
    account_client, desktop_root,
    gateway::Gateway,
    reopen_client,
    window::{AccountClosed, PaWindow, ReopenEvent},
};
use flowy_ui::{
    Accent, Density, GlobalTheme, ResolvedTheme, ThemeMode, ThemeOptions,
};
use gpui::{Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mode = args.next();
    let (limit, journey) = match (mode.as_deref(), args.next(), args.next()) {
        (Some("--synthetic-preview"), None, None) => (21, None),
        (Some("--synthetic-preview"), Some(raw), None)
            if raw.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (
                raw.parse::<usize>()
                    .ok()
                    .filter(|n| (1..=21).contains(n))
                    .ok_or("invalid request limit")?,
                None,
            )
        }
        // The normal account gateway requires a positive ceiling. The
        // read-only client never submits and exit checks for zero requests.
        (Some("--synthetic-reopen"), Some(name), None) => (1, Some(name)),
        _ => {
            return Err("explicit preview or synthetic journey required".into());
        }
    };
    let reopening = journey.is_some();
    let data = desktop_root()?;
    let gateway = Gateway::connect(&data, limit)?;
    let runtime =
        tokio::runtime::Runtime::new().map_err(|_| "runtime unavailable")?;
    let handle = runtime.handle().clone();
    let client = if let Some(name) = journey {
        reopen_client(gateway.clone(), &name, handle)?
    } else {
        account_client(gateway.clone(), &data.join("pa-trial"), handle)?
    };
    gpui_platform::application().run(move |cx| {
        gpui_kit::base::init(cx);
        flowy_ui::init_system_fonts(cx);
        flowy_ui::install_initial_tab_focus(cx).detach();
        GlobalTheme::set_static(
            ResolvedTheme::resolve(
                ThemeOptions {
                    mode: ThemeMode::Light,
                    accent: Accent::Default,
                    density: Density::Regular,
                    font_size: 14,
                },
                false,
            ),
            cx,
        );
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(1024.), px(760.)), cx);
        if cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    focus: !reopening,
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| PaWindow::new(client, window, cx));
                    cx.subscribe(&view, |_, _: &AccountClosed, cx| cx.quit())
                        .detach();
                    if reopening {
                        cx.subscribe(&view, |_, event: &ReopenEvent, _| {
                            println!("{}", serde_json::json!(event));
                        })
                        .detach();
                    }
                    view
                },
            )
            .is_err()
        {
            cx.quit();
        }
    });
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    if reopening {
        println!(
            "{}",
            serde_json::json!({
                "event":"reopen_exit","requests":gateway.requests()
            })
        );
        if gateway.requests() != 0 {
            return Err("unexpected inference during read-only reopen".into());
        }
    }
    if gateway.requests() > 0 {
        println!("{}", gateway.usage()?);
    }
    Ok(())
}
