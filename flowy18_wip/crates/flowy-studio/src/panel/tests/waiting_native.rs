//! Opt-in native replay with synthetic events and an isolated session store.
use super::super::StudioPanel;
use flowy_agent::{BranchHeartbeat, ChatHistory, ChatLine, TurnStatus};
use flowy_ui::{self as theme, UiContext};
use gpui::{AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use std::path::PathBuf;

#[test]
#[ignore = "opens the desktop and captures synthetic waiting states"]
fn waiting_native_replay() {
    replay(false);
}

#[test]
#[ignore = "native travel and document progress replay"]
fn progress_native_replay() {
    replay(true);
}

fn progress_rows(index: usize) -> Vec<ChatLine> {
    let travel = index < 3;
    let mut rows = vec![ChatLine::User {
        text: if travel {
            "帮我安排云南七日游"
        } else {
            "汇总两份销售报表"
        }
        .into(),
        message_id: None,
        submission: None,
    }];
    for (i, target) in ["sales.xlsx", "sales.xlsx", "sales.xlsx", "orders.xlsx"]
        .iter()
        .enumerate()
    {
        let running = index.is_multiple_of(3) && i == 3;
        rows.push(ChatLine::ToolCall {
            name: if travel { "web_search" } else { "read_file" }.into(),
            call_id: i.to_string(),
            running,
            target: if travel {
                String::new()
            } else {
                (*target).into()
            },
        });
        if !running {
            rows.push(ChatLine::ToolResult {
                call_id: i.to_string(),
                is_error: false,
                text: if travel { r#"{"status":"parsed","results":[{"url":"https://example.org/rail","title":"Train schedules"},{"url":"https://example.org/travel","title":"Yunnan travel guide"}]}"# } else { "private" }.into(),
            });
        }
    }
    rows
}

fn replay(progress: bool) {
    let path = PathBuf::from(std::env::var_os("FLOWY_CHAT_CAPTURE").unwrap());
    assert!(flowy_core::fs::is_dir(&path));
    let root = crate::test_support::temp_test_path("waiting-replay");
    let mut config = crate::test_support::test_studio_config(root.clone());
    let dark = std::env::var_os("FLOWY_CHAT_DARK").is_some();
    config.i18n.set_locale(if dark {
        flowy_i18n::Locale::En
    } else {
        flowy_i18n::Locale::ZhCn
    });
    gpui_platform::application().run(move |cx| {
        gpui_kit::base::init(cx);
        theme::init_system_fonts(cx);
        let bounds = Bounds::centered(
            None,
            size(px(if dark { 500. } else { 780. }), px(460.)),
            cx,
        );
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                move |window, cx| {
                    window.set_rem_size(px(if dark { 18. } else { 16. }));
                    let ui = UiContext::new(
                        theme::ThemeOptions {
                            mode: if dark {
                                theme::ThemeMode::Dark
                            } else {
                                theme::ThemeMode::Light
                            },
                            ..Default::default()
                        },
                        false,
                        cx,
                    );
                    cx.new(|cx| {
                        let mut panel =
                            StudioPanel::new(config, ui, window, cx);
                        panel.pump = None;
                        panel.host_owns_shell_top_bar = true;
                        let sid = panel.agent.create_router_session().unwrap();
                        panel.open_session(&sid, cx);
                        assert_eq!(panel.surface, crate::StudioSurface::Chat);
                        panel
                    })
                },
            )
            .unwrap();
        cx.spawn(async move |cx| {
            let window_handle: gpui::AnyWindowHandle = handle.into();
            let mut samples = [Vec::new(), Vec::new()];
            for round in 0..if progress { 1 } else { 10 } {
                for (index, action) in [
                    "sending",
                    "thinking",
                    "web_search: private",
                    "read_file: private",
                    "waiting_for_user",
                    "writing",
                    "error",
                ]
                .iter()
                .enumerate()
                {
                    if round == 0 {
                        cx.background_executor()
                            .timer(crate::motion::FAST)
                            .await;
                    }
                    if progress && index == 6 {
                        break;
                    }
                    let start = std::time::Instant::now();
                    handle
                        .update(cx, |panel, _, cx| {
                            let sid = panel.agent.active_session_id().unwrap();
                            panel.agent.set_session_running_heartbeat_for_test(
                                &sid,
                                BranchHeartbeat {
                                    current_action: (*action).into(),
                                    ..BranchHeartbeat::default()
                                },
                            );
                            panel.submission_pending = index == 0;
                            panel.status = match *action {
                                "sending" => TurnStatus::Idle,
                                "waiting_for_user" => {
                                    TurnStatus::WaitingForUser
                                }
                                "error" => TurnStatus::Error {
                                    message: "internal".into(),
                                },
                                _ => TurnStatus::Running,
                            };
                            let mut h = ChatHistory {
                                status: panel.status.clone(),
                                ..ChatHistory::default()
                            };
                            h.rows.push(ChatLine::User {
                                text: "帮我安排周末两天的行程".into(),
                                message_id: None,
                                submission: None,
                            });
                            if index >= 5 {
                                h.rows.push(ChatLine::Assistant {
                                    text: "周六上午可以先去湖边散步。".into(),
                                    message_id: None,
                                });
                                h.streaming = Some(1);
                            }
                            if progress {
                                h.rows = progress_rows(index);
                                h.streaming = None;
                                panel.submission_pending = false;
                                panel.status = if index % 3 == 0 {
                                    TurnStatus::Running
                                } else {
                                    TurnStatus::Completed
                                };
                                h.status = panel.status.clone();
                            }
                            panel.feed.update(cx, |feed, cx| {
                                feed.sync_history(Some(sid), h, cx);
                                if progress {
                                    feed.test_set_turn_expanded(
                                        1,
                                        index % 3 == 2,
                                        cx,
                                    );
                                }
                            });
                            panel.refresh_working(cx);
                            if progress {
                                cx.notify();
                                return;
                            }
                            assert_eq!(
                                panel.working.read(cx).is_visible(),
                                index != 5
                            );
                            if index == 3 {
                                let duration =
                                    crate::composer_state::wait_duration(
                                        Some(12),
                                        &panel.i18n,
                                    );
                                panel.working.update(cx, |w, cx| {
                                    w.set_elapsed(duration, cx);
                                });
                            }
                            cx.notify();
                        })
                        .unwrap();
                    if progress {
                        window_handle
                            .update(cx, |_, window, cx| {
                                window.draw(cx).clear(cx);
                            })
                            .unwrap();
                        cx.background_executor()
                            .timer(crate::motion::AUTO_HEIGHT)
                            .await;
                    }
                    window_handle
                        .update(cx, |_, window, cx| {
                            window.draw(cx).clear(cx);
                            if index == 0 || index == 5 {
                                samples[usize::from(index == 5)]
                                    .push(start.elapsed().as_micros());
                            }
                            if round != 0 {
                                return;
                            }
                            window
                                .render_to_image()
                                .unwrap()
                                .save(
                                    path.join(format!(
                                        "wait-{dark}-{index}.png"
                                    )),
                                )
                                .unwrap();
                        })
                        .unwrap();
                }
            }
            for mut sample in samples.into_iter().filter(|s| s.len() == 10) {
                sample.sort_unstable();
                eprintln!(
                    "waiting replay median {} us, max {} us",
                    u128::midpoint(sample[4], sample[5]),
                    sample[9]
                );
            }
            window_handle.update(cx, |_, _, cx| cx.quit()).unwrap();
        })
        .detach();
    });
    let _ = std::fs::remove_dir_all(root);
}
