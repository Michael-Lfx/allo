use super::*;

mod native;

fn snapshot(text: &str, status: TurnStatus) -> ChatHistory {
    ChatHistory {
        rows: vec![user_line("写个故事"), assistant_line(text)],
        // Deliberately leave a stale index at terminal transitions.
        streaming: Some(1),
        status,
        ..ChatHistory::default()
    }
}

#[gpui::test]
fn streaming_lifecycle_keeps_final_text_and_ignores_stale_markers(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("story".into()), cx)
    });
    for (session, text, status, live, ready) in [
        ("story", "  ", TurnStatus::Running, false, false),
        ("story", "第一段", TurnStatus::Running, true, false),
        ("story", "第二段", TurnStatus::Running, true, false),
        ("story", "第二段👩‍💻", TurnStatus::Completed, false, true),
        ("other", "历史消息", TurnStatus::Completed, false, false),
        ("other", "中途", TurnStatus::Running, true, false),
        ("other", "中途停止", TurnStatus::Stopped, false, false),
        ("other", "重新开始", TurnStatus::Running, true, false),
        (
            "other",
            "保留内容",
            TurnStatus::Error {
                message: "offline".to_owned(),
            },
            false,
            false,
        ),
    ] {
        cx.update(|window, cx| {
            feed.update(cx, |f, cx| {
                f.sync_history(
                    Some(session.into()),
                    snapshot(text, status),
                    cx,
                );
                assert_eq!(f.streaming_reply().is_some(), live);
                assert_eq!(f.finished_reply.is_some(), ready);
                if !f.history.status.is_busy() {
                    assert!(f.projection.streaming.is_none());
                }
                assert_eq!(f.lines.last(), Some(&assistant_line(text)));
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            cx.debug_bounds("chat-stream-tail").is_some(),
            live,
            "{text}"
        );
    }
}

#[gpui::test]
fn streaming_appended_prose_schedules_frames_until_stop(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("paint".into()), cx)
    });
    let mut draw = |text: &str, status| {
        cx.update(|window, cx| {
            // Deliver requests from any automatic draw between test updates.
            window.simulate_next_frame(cx);
            feed.update(cx, |f, cx| {
                f.sync_history(
                    Some("paint".into()),
                    snapshot(text, status),
                    cx,
                );
            });
            window.draw(cx).clear(cx);
            window.simulate_next_frame(cx)
        })
    };
    draw("Story", TurnStatus::Running);
    let initial = draw("Story", TurnStatus::Running);
    let appended = draw("Story begins", TurnStatus::Running);
    let stopped = draw("Story begins", TurnStatus::Stopped);
    assert!(
        appended > initial,
        "initial {initial}, appended {appended}, stopped {stopped}"
    );
    assert_eq!(draw("Story begins", TurnStatus::Stopped), 0);
}

#[gpui::test]
fn streaming_line_wrap_moves_the_painted_row_but_keeps_bottom_follow(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("wrap".into()), cx)
    });
    cx.simulate_resize(gpui::size(px(360.), px(480.)));
    let mut draw = |text: &str| {
        cx.update(|window, cx| {
            feed.update(cx, |f, cx| {
                f.sync_history(
                    Some("wrap".into()),
                    snapshot(text, TurnStatus::Running),
                    cx,
                );
            });
            window.draw(cx).clear(cx);
        });
        cx.read_entity(&feed, |f, _| {
            assert_eq!(f.list.logical_scroll_top().item_ix, f.lines.len());
        });
        cx.debug_bounds("chat-stream-tail").unwrap().top()
    };
    let mut text = "一段很长的故事。\n\n".repeat(18);
    let start = draw(&text);
    text.push_str("又是一行。");
    assert!(draw(&text) > start);
}

#[gpui::test]
fn streaming_long_story_stays_detached_until_explicit_jump(
    cx: &mut TestAppContext,
) {
    let story =
        ("春天来了，花园里的小鸟唱起歌。".repeat(20) + "\n\n").repeat(100);
    assert!(story.chars().count() >= 30_000);
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("long".into()), cx)
    });
    let first = std::time::Instant::now();
    cx.update(|window, cx| {
        feed.update(cx, |f, cx| {
            f.sync_history(
                Some("long".into()),
                snapshot("春天来了", TurnStatus::Running),
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("chat-stream-tail").is_some());
    eprintln!("first frame {:?}", first.elapsed());
    let mut text = story;
    for (step, status) in [
        TurnStatus::Running,
        TurnStatus::Running,
        TurnStatus::Completed,
    ]
    .into_iter()
    .enumerate()
    {
        text.push_str("晚安。");
        let started = std::time::Instant::now();
        cx.update(|window, cx| {
            feed.update(cx, |f, cx| {
                if step == 1 {
                    f.list.scroll_to(ListOffset {
                        item_ix: 1,
                        offset_in_item: px(36.),
                    });
                }
                f.sync_history(
                    Some("long".into()),
                    snapshot(&text, status),
                    cx,
                );
            });
            window.draw(cx).clear(cx);
        });
        eprintln!("story frame {step} {:?}", started.elapsed());
        if step > 0 {
            assert!(cx.debug_bounds("chat-jump-latest-pill").is_some());
            cx.read_entity(&feed, |f, _| {
                assert_eq!(f.list.logical_scroll_top().offset_in_item, px(36.));
                assert!(!f.current_reading_state().follow_bottom);
            });
        }
    }
    cx.update(|window, cx| {
        feed.update(cx, ChatFeed::jump_to_latest);
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("chat-jump-latest-pill").is_none());
    cx.read_entity(&feed, |f, _| {
        assert!(f.current_reading_state().follow_bottom);
    });
}

#[gpui::test]
fn streaming_selection_pins_visible_lines_across_completion(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, point};
    use gpui_kit::base::{TextSelection, TextSelectionLayer};

    struct Reader(gpui::Entity<ChatFeed>);
    impl Render for Reader {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(TextSelectionLayer)
                .child(crate::chat::chat_feed(self.0.clone()))
        }
    }
    let mut text =
        "Once upon a time there was a little fox in the woods.\n\n".repeat(120);
    let (reader, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        Reader(cx.new(|cx| {
            let mut feed = ChatFeed::new(
                ui,
                I18n::embedded("Flowy"),
                Some("select".into()),
                cx,
            );
            feed.sync_history(
                Some("select".into()),
                snapshot(&text, TurnStatus::Running),
                cx,
            );
            feed
        }))
    });
    let feed = cx.read_entity(&reader, |r, _| r.0.clone());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx.debug_bounds("chat-final-bubble").unwrap();
    // Start inside a visible line, clear of the blank paragraph separator.
    let start = point(bounds.left() + px(3.), px(96.));
    let end = point(bounds.left() + px(140.), px(162.));
    let mods = Modifiers::default();
    cx.simulate_mouse_down(start, MouseButton::Left, mods);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), mods);
    cx.simulate_mouse_up(end, MouseButton::Left, mods);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let selected = cx.update(TextSelection::selected_text);
    assert!(selected.contains("fox"), "{selected:?}");
    let anchor = cx.read_entity(&feed, |f, _| f.list.logical_scroll_top());
    assert_eq!(anchor.item_ix, 1);
    for status in [TurnStatus::Running, TurnStatus::Completed] {
        text.push_str("Another paragraph.\n\n");
        cx.update(|window, cx| {
            feed.update(cx, |f, cx| {
                f.sync_history(
                    Some("select".into()),
                    snapshot(&text, status),
                    cx,
                );
            });
            window.draw(cx).clear(cx);
        });
        assert_eq!(cx.update(TextSelection::selected_text), selected);
        assert_eq!(
            cx.read_entity(&feed, |f, _| f.list.logical_scroll_top()),
            anchor
        );
    }
}

#[gpui::test]
fn foreground_wait_does_not_flash_between_packets_or_on_queued_followups(
    cx: &mut TestAppContext,
) {
    let (feed, cx) = cx.add_window_view(|_, cx| {
        let ui = UiContext::new(theme::ThemeOptions::default(), false, cx);
        ChatFeed::new(ui, I18n::embedded("Flowy"), Some("wait".into()), cx)
    });
    for (text, cursor, queued, waiting) in [
        ("  ", Some(1), false, true),
        ("Hello", Some(1), false, false),
        ("Hello", None, false, false),
        ("Hello", None, true, false),
    ] {
        let mut h = snapshot(text, TurnStatus::Running);
        h.streaming = cursor;
        if queued {
            h.rows.push(user_line("next"));
            h.pending_user_rows = 1;
        }
        feed.update(cx, |f, cx| {
            f.sync_history(Some("wait".into()), h, cx);
            assert_eq!(f.foreground_wait(Some("chat.thinking")), waiting);
            assert_eq!(f.foreground_wait(None), waiting);
            assert_eq!(
                f.foreground_wait(Some("chat.reading_file")),
                waiting || cursor.is_none()
            );
        });
    }
}
