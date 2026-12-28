//! Standalone preview, explicitly launched by the tester. Never auto-submit.
use flowy_pa_client::{
    account_client, desktop_root,
    gateway::Gateway,
    window::{AccountClosed, PaWindow},
};
use flowy_ui::{
    Accent, Density, GlobalTheme, ResolvedTheme, ThemeMode, ThemeOptions,
};
use gpui::{Bounds, WindowBounds, WindowOptions, prelude::*, px, size};

fn main() -> Result<(), String> {
    if std::env::args().nth(1).as_deref() != Some("--synthetic-preview") {
        return Err("explicit trial required".into());
    }
    let data = desktop_root()?;
    let gateway = Gateway::connect(&data, 21)?;
    let runtime =
        tokio::runtime::Runtime::new().map_err(|_| "runtime unavailable")?;
    let client = account_client(
        gateway.clone(),
        &data.join("pa-trial"),
        runtime.handle().clone(),
    )?;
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
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| PaWindow::new(client, window, cx));
                    cx.subscribe(&view, |_, _: &AccountClosed, cx| cx.quit())
                        .detach();
                    view
                },
            )
            .is_err()
        {
            cx.quit();
        }
    });
    runtime.shutdown_timeout(std::time::Duration::from_secs(3));
    if gateway.requests() > 0 {
        println!("{}", gateway.usage()?);
    }
    Ok(())
}
