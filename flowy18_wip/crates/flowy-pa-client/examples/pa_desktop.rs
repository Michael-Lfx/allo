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
use serde_json::json;
use std::time::{Duration, Instant};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mode = args.next();
    let live = mode.as_deref() == Some("--synthetic-live");
    let (limit, journey) = match (mode.as_deref(), args.next(), args.next()) {
        (Some("--synthetic-preview"), None, None) => (21, None),
        (Some("--synthetic-preview" | "--synthetic-live"), Some(raw), None)
            if raw.bytes().all(|b| b.is_ascii_digit()) =>
        {
            let cap = if live { 30 } else { 21 };
            (
                raw.parse::<usize>()
                    .ok()
                    .filter(|n| (1..=cap).contains(n))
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
    let start = Instant::now();
    let client = if let Some(name) = journey {
        reopen_client(gateway.clone(), &name, handle)?
    } else if live {
        let root = tempfile::Builder::new()
            .prefix("synthetic-pa-")
            .tempdir()
            .map_err(|_| "temp unavailable")?
            .keep();
        println!(
            "{}",
            json!({"ms":start.elapsed().as_millis(),"root":root,"limit":limit})
        );
        account_client(gateway.clone(), &root, handle)?
    } else {
        account_client(gateway.clone(), &data.join("pa-trial"), handle)?
    };
    let observer = gateway.clone();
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
                    focus: !reopening && !live,
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| {
                        let view = PaWindow::new(client, window, cx);
                        if !live {
                            return view;
                        }
                        view.observe_synthetic(move |mut event| {
                            event["ms"] = json!(start.elapsed().as_millis());
                            event["requests"] = json!(observer.requests());
                            event["streams_idle"] =
                                json!(observer.wait_for_idle(Duration::ZERO));
                            println!("{event}");
                        })
                    });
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
    let idle = !live || gateway.wait_for_idle(Duration::from_secs(3));
    runtime.shutdown_timeout(Duration::from_secs(3));
    if live {
        let turns = gateway.turn_ids();
        println!(
            "{}",
            json!({
                "ms":start.elapsed().as_millis(),"event":"live_exit",
                "turns":turns,"requests":gateway.requests(),"streams_idle":idle
            })
        );
        if turns.is_empty() {
            return Err("no model turn observed".into());
        }
        std::thread::sleep(Duration::from_secs(3));
        let mut usage = gateway.usage()?;
        usage["ms"] = json!(start.elapsed().as_millis());
        println!("{usage}");
        if !idle
            || usage["reconciled"] != true
            || gateway.turn_ids() != turns
            || usage["requests"] != turns.len()
            || !usage["turns"].as_array().is_some_and(|rows| {
                rows.iter()
                    .map(|row| row["turn_id"].as_str())
                    .eq(turns.iter().map(|id| Some(id.as_str())))
            })
        {
            return Err("incomplete stream or usage receipt".into());
        }
        return Ok(());
    }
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
