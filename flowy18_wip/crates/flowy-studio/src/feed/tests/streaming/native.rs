//! Opt-in desktop replay. Uses the real feed without an agent, credentials or
//! application storage. `FLOWY_CHAT_CAPTURE` must name an existing output folder.
use super::*;
use gpui::{Bounds, Entity, WindowBounds, WindowOptions, size};
use std::path::PathBuf;

struct Reader {
    feed: Entity<ChatFeed>,
}

impl Render for Reader {
    fn render(
        &mut self,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .font(theme::ui_font_for_locale("zh-CN"))
            .bg(self.feed.read(cx).theme.canvas())
            .child(gpui_kit::base::TextSelectionLayer)
            .child(crate::chat::chat_feed(self.feed.clone()))
    }
}

#[test]
#[ignore = "opens a native window and captures synthetic chat frames"]
fn streaming_native_story_replay() {
    let path = PathBuf::from(std::env::var_os("FLOWY_CHAT_CAPTURE").unwrap());
    assert!(flowy_core::fs::is_dir(&path));
    let dark = std::env::var_os("FLOWY_CHAT_DARK").is_some();
    gpui_platform::application().run(move |cx| {
        gpui_kit::base::init(cx);
        theme::init_system_fonts(cx);
        let width = if dark { 420. } else { 760. };
        let bounds = Bounds::centered(None, size(px(width), px(500.)), cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(gpui::TitlebarOptions {
                        title: Some("Flowy · #837".into()),
                        ..Default::default()
                    }),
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
                    let mut labels = I18n::embedded("Flowy");
                    labels.set_locale(flowy_i18n::Locale::ZhCn);
                    cx.new(|cx| Reader {
                        feed: cx.new(|cx| {
                            ChatFeed::new(
                                ui,
                                labels,
                                Some("capture".into()),
                                cx,
                            )
                        }),
                    })
                },
            )
            .unwrap();
        let feed = handle.read(cx).unwrap().feed.clone();
        let handle: gpui::AnyWindowHandle = handle.into();
        cx.spawn(async move |cx| {
            let mut text = String::from("## 夜班列车\n\n站台上只剩下一个人。");
            let chunks = [
                "",
                "他抬头看见一盏灯，",
                "在雨里慢慢亮了起来。",
                "",
                "\n\n| 车站 | 时间 |\n|---|---|\n| 林间 | 22:10 |",
                "\n| 山顶 | 23:30 |",
                "",
            ];
            for (index, chunk) in chunks.iter().enumerate() {
                cx.background_executor().timer(crate::motion::FAST).await;
                text.push_str(chunk);
                let complete = index + 1 == chunks.len();
                let status = if complete {
                    TurnStatus::Completed
                } else {
                    TurnStatus::Running
                };
                handle
                    .update(cx, |_, _, cx| {
                        feed.update(cx, |feed, cx| {
                            feed.sync_history(
                                Some("capture".into()),
                                snapshot(&text, status),
                                cx,
                            );
                        });
                    })
                    .unwrap();
                cx.background_executor()
                    .timer(crate::motion::FAST_FADE / 3)
                    .await;
                handle
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear(cx);
                        let frame = window.render_to_image().unwrap();
                        frame
                            .save(
                                path.join(format!("story-{dark}-{index}.png")),
                            )
                            .unwrap();
                        if complete {
                            cx.quit();
                        }
                    })
                    .unwrap();
            }
        })
        .detach();
    });
}
