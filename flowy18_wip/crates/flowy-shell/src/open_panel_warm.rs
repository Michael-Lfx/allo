//! macOS-only idle prewarm for `NSOpenPanel`.
//!
//! The first `openPanel` in a process loads the out-of-process Open/Save panel
//! service (ViewBridge), which often costs around a second on the user's click.
//! Creating one throwaway panel a few seconds after launch moves that cold cost
//! off the workspace "choose folder" path.

use std::time::Duration;

use gpui::App;
use objc2::MainThreadMarker;
use objc2_app_kit::NSOpenPanel;

const IDLE_DELAY: Duration = Duration::from_secs(3);

pub(crate) fn schedule(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(IDLE_DELAY).await;
        let _ = cx.update(|_| {
            let Some(mtm) = MainThreadMarker::new() else {
                tracing::warn!(
                    target: "flowy.boot",
                    stage = "shell::open_panel_warm",
                    "skipped: not on the AppKit main thread"
                );
                return;
            };
            let _panel = NSOpenPanel::openPanel(mtm);
            tracing::debug!(
                target: "flowy.boot",
                stage = "shell::open_panel_warm",
                delay_secs = IDLE_DELAY.as_secs(),
                "prewarmed NSOpenPanel"
            );
        });
    })
    .detach();
}
