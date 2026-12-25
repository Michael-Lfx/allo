use super::{ChatLine, I18n, WorkStageCanvasView};
use flowy_ui::{ResolvedTheme, ThemeMode, ThemeOptions};
use gpui::{
    Context, IntoElement, Render, TestAppContext, Window, div, prelude::*, px,
};

struct Cards {
    lines: Vec<ChatLine>,
    streaming_row: Option<usize>,
    theme: ResolvedTheme,
    i18n: I18n,
}

impl Render for Cards {
    fn render(
        &mut self,
        _: &mut Window,
        _: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        div().w(px(320.)).flex().flex_col().children(
            self.lines.iter().enumerate().filter_map(|(ix, line)| {
                WorkStageCanvasView::render_message_card(
                    ix,
                    line,
                    self.streaming_row,
                    &gpui::ScrollHandle::new(),
                    &self.i18n,
                    self.theme,
                )
            }),
        )
    }
}

#[gpui::test]
fn work_stage_streaming_markdown_switches_to_settled(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, _| Cards {
        theme: ResolvedTheme::resolve(ThemeOptions::default(), false),
        i18n: I18n::embedded("Flowy"),
        streaming_row: Some(1),
        lines: vec![
            ChatLine::ArtifactText {
                text: "| A | B |\n| --- | --- |\n| x | y |".into(),
            },
            ChatLine::Assistant {
                text: "```rust\nlet n = 1;".into(),
                message_id: None,
            },
        ],
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let code = cx.debug_bounds("markdown-code-wrap").expect("code block");
    // Each side has a 1px border and 16px of horizontal padding.
    assert_eq!(code.left(), px(17.));
    assert_eq!(code.right(), px(320. - 17.));
    // Crossing the legacy streaming limit retains both Markdown blocks.
    view.update(cx, |cards, cx| {
        cards.lines[1] = ChatLine::Assistant {
            text: format!("```rust\n{}\n```", "a".repeat(16 * 1024)),
            message_id: None,
        };
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("markdown-code-wrap").is_some());
    assert!(cx.debug_bounds("markdown-table-scroll").is_some());
    view.update(cx, |cards, cx| {
        cards.streaming_row = None;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("markdown-code-wrap").is_some());
}

#[gpui::test]
fn work_stage_markdown_only_for_assistant_and_artifact(
    cx: &mut TestAppContext,
) {
    let code = "```rust\nlet answer = 42;\n```";
    let table = "| Name | Count |\n| --- | ---: |\n| A | 2 |";
    for mode in [ThemeMode::Light, ThemeMode::Dark] {
        let theme = ResolvedTheme::resolve(
            ThemeOptions {
                mode,
                ..ThemeOptions::default()
            },
            false,
        );
        let i18n = I18n::embedded("Flowy");
        assert!(
            WorkStageCanvasView::render_message_card(
                0,
                &ChatLine::ArtifactText { text: "  ".into() },
                None,
                &gpui::ScrollHandle::new(),
                &i18n,
                theme,
            )
            .is_none()
        );
        let (view, cx) = cx.add_window_view(|_, _| Cards {
            theme,
            i18n,
            streaming_row: None,
            lines: vec![
                ChatLine::User {
                    text: code.into(),
                    message_id: None,
                    submission: None,
                },
                ChatLine::AutomationResult {
                    text: table.into(),
                    meta: None,
                },
            ],
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("markdown-code-wrap").is_none());
        assert!(cx.debug_bounds("markdown-table-scroll").is_none());
        view.update(cx, |cards, cx| {
            cards.lines.extend([
                ChatLine::Assistant {
                    text: code.into(),
                    message_id: None,
                },
                ChatLine::ArtifactText { text: table.into() },
            ]);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        for selector in ["markdown-code-wrap", "markdown-table-scroll"] {
            let bounds = cx.debug_bounds(selector).expect("Markdown block");
            assert!(bounds.size.width > px(0.) && bounds.size.width < px(320.));
        }
    }
}
