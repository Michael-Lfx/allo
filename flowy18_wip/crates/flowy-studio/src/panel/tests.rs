use super::*;
use flowy_agent::LlmConfig;
use gpui::{AppContext, Context, TestAppContext, Window};

mod board_integration;
mod board_surfaces_and_i18n;
mod composer_and_quote;
mod composer_integration;
mod dialogue_memory_preview;
mod dialogue_memory_selection_tests;
mod drawer_and_diagnostics;
mod long_chat_window;
mod pending_cards;
mod submission_queue;
mod ui0_ab_integration;
mod ui0a_work_stage;
mod ui0b_work_revision;
mod ui0c_draft_and_memory_boundary;
mod verification_and_attention;
mod waiting_native;
mod workspace_and_cold_start;

/// Builds a panel inside its own window: `StudioPanel::new` needs the
/// window that owns its deferred work, and the tests only ever read state.
fn open_panel(
    cx: &TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<'_, StudioPanel>) -> StudioPanel,
) -> Entity<StudioPanel> {
    let mut panel = None;
    cx.update(|cx| {
        let slot = &mut panel;
        cx.open_window(gpui::WindowOptions::default(), move |window, cx| {
            let built = cx.new(|cx| build(window, cx));
            *slot = Some(built.clone());
            built
        })
        .expect("the test window opens");
    });
    panel.expect("the panel was built with its window")
}

/// Closes all open test windows and drains GPUI teardown so any prior
/// `StudioPanel`/`AgentHandle` releases its single-host execution lock
/// before a simulated restart opens a new panel over the same root.
fn close_test_windows(cx: &TestAppContext) {
    let windows = cx.read(gpui::App::windows);
    cx.update(|cx| {
        for window in windows {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    });
    // Flush multi-level GPUI entity drops (StudioPanel -> WorkbenchDrawer /
    // DialogueMemoryController -> AgentHandle) so RuntimeOwner::drop runs and
    // releases <db>-exec.lock before the restarted panel boots.
    for _ in 0..8 {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.update(|_| {});
    }
    cx.run_until_parked();
}

/// The prompt text the user sees: queued programmatic text wins over the
/// editor state, which only receives it at the top of `render`.
fn visible_prompt(panel: &StudioPanel, cx: &gpui::App) -> String {
    match panel.prompt_pending.as_deref() {
        Some(pending) => pending.to_owned(),
        None => panel.prompt.read(cx).value().to_string(),
    }
}

/// Positive composer cases use an actual creation catalog binding.
/// Ordinary PA input must never drain the Studio queue.
fn open_opus(
    panel: &mut StudioPanel,
    cx: &mut Context<'_, StudioPanel>,
) -> String {
    let sid = panel.agent.create_router_session().unwrap();
    panel.agent.bind_opus_for_test(&sid).unwrap();
    panel.open_session(&sid, cx);
    sid
}

fn submission_panel(
    cx: &mut TestAppContext,
    tag: &str,
) -> (Entity<StudioPanel>, PathBuf) {
    let root = crate::test_support::temp_test_path(&format!(
        "flowy-studio-submit-{tag}"
    ));
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            crate::test_support::test_studio_config(root.clone()),
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, cx| {
        panel.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        panel.cloud_ready = true;
        cx.notify();
    });
    (panel, root)
}

fn open_cold_panel(
    cx: &mut TestAppContext,
    tag: &str,
) -> (Entity<StudioPanel>, PathBuf) {
    let root =
        crate::test_support::temp_test_path(&format!("flowy-studio-{tag}"));
    let panel = open_panel(cx, |window, cx| {
        let ui = UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
        StudioPanel::new(
            StudioConfig {
                llm: LlmConfig {
                    api_key: None,
                    base_url: String::new(),
                    model: String::new(),
                    provider: "flowy".into(),
                    ..LlmConfig::default()
                },
                ..crate::test_support::test_studio_config(root.clone())
            },
            ui,
            window,
            cx,
        )
    });
    panel.update(cx, |panel, _| {
        while panel.agent.is_initializing() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
    (panel, root)
}
