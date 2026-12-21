use super::{ChatLine, I18n, WorkStageCanvasView};
use flowy_ui::{ResolvedTheme, ThemeMode, ThemeOptions};
use gpui::{
    Context, IntoElement, Render, TestAppContext, Window, div, prelude::*, px,
};

struct Cards {
    lines: Vec<ChatLine>,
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
                    ix, line, &self.i18n, self.theme,
                )
            }),
        )
    }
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
                &i18n,
                theme,
            )
            .is_none()
        );
        let (view, cx) = cx.add_window_view(|_, _| Cards {
            theme,
            i18n,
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
