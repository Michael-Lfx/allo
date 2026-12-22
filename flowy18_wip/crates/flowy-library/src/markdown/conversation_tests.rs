use super::*;
use gpui::{Modifiers, MouseButton, ScrollHandle, point, px};
use gpui_kit::base::{TextSelection, TextSelectionLayer};

struct Conversation {
    i18n: I18n,
    scroll: ScrollHandle,
    source: String,
    streaming: bool,
}

impl gpui::Render for Conversation {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        let theme = ResolvedTheme::resolve(ThemeOptions::default(), false);
        let i18n = &self.i18n;
        let scroll = self.scroll.clone();
        div()
            .w(px(320.))
            .h(px(240.))
            .child(TextSelectionLayer)
            .child(
                flowy_ui::scroll_area("conversation", &theme)
                    .track_scroll(&self.scroll)
                    .a11y_label(i18n.t("a11y.scroll_table_preview"))
                    .h(px(240.))
                    .child(div().id("conversation-body").w_full().child(
                        super::super::render_message(
                            &self.source,
                            self.streaming,
                            theme,
                            i18n,
                            move |delta| {
                                let mut p = scroll.offset();
                                p.y -= delta;
                                scroll.set_offset(p);
                            },
                        ),
                    )),
            )
    }
}
fn draw(cx: &mut gpui::VisualTestContext) {
    cx.update(|w, c| w.draw(c).clear(c));
}

#[gpui::test]
fn inline_code_highlight_skips_headings(cx: &mut gpui::TestAppContext) {
    for streaming in [true, false] {
        for (source, highlighted) in [
            ("## Future 与 `.await`\n\n", false),
            ("### `.await` 的语义\n\n", false),
            ("调用 `.await`\n\n", true),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| Conversation {
                i18n: I18n::embedded("Flowy"),
                scroll: ScrollHandle::new(),
                source: source.into(),
                streaming,
            });
            draw(cx);
            draw(cx);
            assert_eq!(
                cx.debug_bounds("markdown-inline-code").is_some(),
                highlighted,
                "{source:?}, streaming={streaming}"
            );
        }
    }
}

#[gpui::test]
fn chat_table_inline_code_stays_inside_cell(cx: &mut gpui::TestAppContext) {
    for streaming in [true, false] {
        let (_, cx) = cx.add_window_view(|_, _| Conversation {
            i18n: I18n::embedded("Flowy"),
            scroll: ScrollHandle::new(),
            source: "| 方案 |\n|---|\n| `tokio` 多线程 |\n".into(),
            streaming,
        });
        draw(cx);
        draw(cx);
        let cell = cx.debug_bounds("markdown-cell-1-0").expect("data cell");
        let code = cx.debug_bounds("markdown-inline-code").expect("code label");
        assert!(code.left() > cell.left() && code.right() < cell.right());
        assert!(code.top() > cell.top() && code.bottom() < cell.bottom());
    }
}

#[gpui::test]
fn markdown_real_table_drag_across_groups(cx: &mut gpui::TestAppContext) {
    use std::fmt::Write as _;
    let mut source = "| name |\n|---|\n".to_owned();
    for i in 1..=1000 {
        writeln!(source, "|row{i:03}|").unwrap();
    }
    let scroll = ScrollHandle::new();
    let (view, cx) = cx.add_window_view(|_, _| Conversation {
        i18n: I18n::embedded("Flowy"),
        scroll: scroll.clone(),
        source,
        streaming: true,
    });
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("markdown-row-900").is_none());
    let row = cx.debug_bounds("markdown-row-20").expect("row 20");
    let h = row.size.height;
    let mods = Modifiers::default();
    let button = MouseButton::Left;
    let mut end = point(px(66.), px(100.));
    for i in (20..=80).step_by(4) {
        let distance = row.top() + h * (i - 20) as f32 - px(80.);
        scroll.set_offset(point(px(0.), -distance));
        draw(cx);
        draw(cx);
        let y = px(80.) + h * 0.5;
        if i == 20 {
            cx.simulate_mouse_down(point(px(9.), y), button, mods);
        }
        end = point(px(66.), y);
        cx.simulate_mouse_move(end, Some(button), mods);
    }
    cx.simulate_mouse_up(end, button, mods);
    draw(cx);
    let expected = (20..=80)
        .map(|i| format!("row{i:03}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(cx.update(TextSelection::selected_text), expected);
    let width = cx.debug_bounds("markdown-cell-80-0").unwrap().size.width;
    let before = cx.debug_bounds("markdown-row-80").unwrap().top();
    view.update(cx, |v, c| {
        v.source.push_str("|a much wider appended row|\n");
        v.streaming = false;
        c.notify();
    });
    draw(cx);
    assert_eq!(cx.update(TextSelection::selected_text), expected);
    assert_eq!(
        cx.debug_bounds("markdown-cell-80-0").unwrap().size.width,
        width
    );
    cx.simulate_mouse_down(point(px(15.), px(45.)), button, mods);
    cx.simulate_mouse_up(point(px(15.), px(45.)), button, mods);
    draw(cx);
    draw(cx);
    assert!(cx.debug_bounds("markdown-cell-80-0").unwrap().size.width > width);
    assert_eq!(cx.debug_bounds("markdown-row-80").unwrap().top(), before);
}

#[gpui::test]
fn markdown_real_code_shapes_long_lines(cx: &mut gpui::TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Conversation {
        i18n: I18n::embedded("Flowy"),
        scroll: ScrollHandle::new(),
        source: format!("~~~json\n{}\n~~~", "a".repeat(50 * 1024)),
        streaming: true,
    });
    draw(cx);
    assert!(cx.debug_bounds("markdown-code-wrap").is_some());
}

#[gpui::test]
fn markdown_real_visual_split_keeps_copy_contiguous(
    cx: &mut gpui::TestAppContext,
) {
    check_copy(cx, "", "abc ".repeat(1500));
}

#[gpui::test]
fn markdown_highlighted_copy_across_pieces(cx: &mut gpui::TestAppContext) {
    check_copy(cx, "rust", "let x = 42; // hello\n".repeat(290));
}

fn check_copy(cx: &mut gpui::TestAppContext, lang: &str, text: String) {
    let scroll = ScrollHandle::new();
    let (_, cx) = cx.add_window_view(|_, _| Conversation {
        i18n: I18n::embedded("Flowy"),
        scroll: scroll.clone(),
        source: format!("~~~{lang}\n{text}\n~~~"),
        streaming: true,
    });
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        cx.debug_bounds("markdown-styled-pieces").is_some(),
        !lang.is_empty()
    );
    let mods = Modifiers::default();
    let button = MouseButton::Left;
    cx.simulate_mouse_down(
        point(px(10.), px(if lang.is_empty() { 17. } else { 39. })),
        button,
        mods,
    );
    cx.simulate_mouse_move(point(px(260.), px(140.)), Some(button), mods);
    scroll.set_offset(point(px(0.), -scroll.max_offset().y));
    draw(cx);
    let end = point(px(285.), px(226.));
    cx.simulate_mouse_move(end, Some(button), mods);
    cx.simulate_mouse_up(end, button, mods);
    draw(cx);
    let copied = cx.update(TextSelection::selected_text);
    assert!(copied.len() > 4096, "copied {} bytes", copied.len());
    assert!(text.contains(&copied));
}

#[gpui::test]
fn streaming_code_retains_only_matching_highlights(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|_, _| Conversation {
        i18n: I18n::embedded("Flowy"),
        scroll: ScrollHandle::new(),
        source: format!("~~~rust\n{}let tail", "let n = 42;\n".repeat(360)),
        streaming: true,
    });
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("markdown-styled-pieces").is_some());
    view.update(cx, |v, c| {
        v.source.push_str(" = 42;\n");
        c.notify();
    });
    draw(cx);
    assert!(cx.debug_bounds("markdown-styled-pieces").is_some());
    view.update(cx, |v, c| {
        v.source =
            format!("~~~unknown-tag\n{}\n~~~", "let n = 42;\n".repeat(360));
        v.streaming = false;
        c.notify();
    });
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("markdown-code-wrap").is_some());
    assert!(cx.debug_bounds("markdown-styled-pieces").is_none());
}
