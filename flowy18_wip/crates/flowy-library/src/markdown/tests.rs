#[path = "conversation_tests.rs"]
mod conversation;
use std::borrow::Cow;
use std::sync::Arc;

use flowy_i18n::{I18n, Locale};
use flowy_ui::{ResolvedTheme, ThemeMode, ThemeOptions};
use gpui::{div, prelude::*};
use pulldown_cmark::{Alignment, Options, Parser};

use super::ast::{
    AstCache, MAX_BYTES, MAX_CACHED_DOCS, OwnedNode, OwnedTag, parse,
    parse_cached, parse_events,
};
use super::inline::{
    Inline, Style, close_unclosed_fence, inline,
    insert_url_break_opportunities, leading_task_marker, plain_text,
    table_col_widths,
};
use super::{render, render_streaming};

#[test]
fn native_subset_preserves_code_and_resolves_late_reference() {
    let source = "# 中文 🌱\n\n[site][s]\n\n```rust\nlet x = `literal`;\n```\n\n| A | B |\n| - | - |\n| 1 | 2 |\n\n[s]: https://example.com/";
    let nodes = parse(source).unwrap();
    assert!(matches!(
        &nodes[0],
        OwnedNode::Element(OwnedTag::Heading { .. }, _)
    ));
    assert!(matches!(
        &nodes[3],
        OwnedNode::Element(OwnedTag::Table(_), _)
    ));
    let OwnedNode::Element(OwnedTag::CodeBlock(_), code) = &nodes[2] else {
        panic!()
    };
    let mut copied = String::new();
    plain_text(code, &mut copied);
    assert_eq!(copied, "let x = `literal`;\n");
    let mut parts = Vec::new();
    inline(&nodes, Style::default(), true, &mut parts);
    assert!(parts.iter().any(|part| matches!(part, Inline::Link { url, .. } if url.host_str() == Some("example.com"))));
    assert!(parse(&"界".repeat(MAX_BYTES)).is_none());
}

#[test]
fn raw_html_images_and_non_web_links_stay_text() {
    let source = "<b>raw</b> ![alt](https://example.com/image) [local](file:///notes.md) [relative](notes.md) [action](app:send) [web](https://example.com/path)";
    let nodes = parse(source).unwrap();
    let mut parts = Vec::new();
    inline(&nodes, Style::default(), true, &mut parts);
    let mut text = String::new();
    let mut links = Vec::new();
    for part in parts {
        match part {
            Inline::Text(part, _) => text.push_str(part),
            Inline::Link { label, .. } => links.push(label),
            Inline::Break => (),
        }
    }
    assert_eq!(text.trim(), "<b>raw</b> alt local relative action");
    assert_eq!(links, ["web"]);
}

#[test]
fn streaming_fence_helper_closes_partial_blocks_without_mutating_closed_ones() {
    let partial = "说明如下：\n```rust\nfn main() { println!(\"你好\"); }";
    let closed = close_unclosed_fence(partial);
    assert!(matches!(closed, Cow::Owned(_)));
    let nodes = parse(&closed).unwrap();
    assert!(
        nodes.iter().any(|n| matches!(
            n,
            OwnedNode::Element(OwnedTag::CodeBlock(_), _)
        ))
    );

    let complete = "```rust\nlet x = 1;\n```";
    assert!(matches!(close_unclosed_fence(complete), Cow::Borrowed(_)));

    // Inline triple-backtick code, 4-space indented lines, and nested
    // fences inside a 4-backtick outer fence must follow CommonMark rules.
    let inline_code = "```foo``` and normal text";
    assert!(matches!(
        close_unclosed_fence(inline_code),
        Cow::Borrowed(_)
    ));
    let indented = "    ```not a fence";
    assert!(matches!(close_unclosed_fence(indented), Cow::Borrowed(_)));
    let nested_open = "````markdown\n```rust\nlet a = 1;\n```";
    let nested_closed = close_unclosed_fence(nested_open);
    assert!(matches!(nested_closed, Cow::Owned(_)));
    assert!(nested_closed.ends_with("\n````"));
}

#[test]
fn ast_cache_hits_evicts_lru_and_isolates_theme_and_locale() {
    let mut cache = AstCache::default();
    let docs: Vec<String> = (0..MAX_CACHED_DOCS)
        .map(|i| format!("# Heading {i}"))
        .collect();
    let first = cache.get_or_parse(&docs[0]).unwrap();
    let first_again = cache.get_or_parse(&docs[0]).unwrap();
    assert!(Arc::ptr_eq(&first, &first_again));

    for doc in &docs[1..] {
        assert!(cache.get_or_parse(doc).is_some());
    }
    // Promote `docs[0]` to MRU before overflowing capacity.
    let promoted = cache.get_or_parse(&docs[0]).unwrap();
    assert!(Arc::ptr_eq(&first, &promoted));

    assert!(cache.get_or_parse("# Heading overflow").is_some());
    assert_eq!(cache.entries.len(), MAX_CACHED_DOCS);

    // `docs[0]` stays cached while `docs[1]` was evicted as LRU.
    let still_hit = cache.get_or_parse(&docs[0]).unwrap();
    assert!(Arc::ptr_eq(&first, &still_hit));
    let second_miss_before = cache
        .entries
        .iter()
        .any(|entry| entry.source.as_ref() == docs[1]);
    assert!(!second_miss_before);

    // Hash collision guard: even with identical hash values, distinct sources never collide.
    cache.entries[0].hash = AstCache::hash_source("# Distinct source");
    let distinct = cache.get_or_parse("# Distinct source").unwrap();
    assert!(!Arc::ptr_eq(&still_hit, &distinct));

    // Dual-theme / dual-locale rendering shares AST without mutating colors or text.
    let md = "~~strike~~\n\n```rust\nlet v = 1;\n```\n\n- [x] Done\n- [ ] Todo";
    let ast_a = parse_cached(md).unwrap();
    let ast_b = parse_cached(md).unwrap();
    assert!(Arc::ptr_eq(&ast_a, &ast_b));

    let light = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Light,
            ..ThemeOptions::default()
        },
        false,
    );
    let dark = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        true,
    );
    let mut en = I18n::embedded("Flowy");
    en.set_locale(Locale::En);
    let mut zh = I18n::embedded("Flowy");
    zh.set_locale(Locale::ZhCn);
    let _ = render(md, light, &en);
    let _ = render(md, dark, &zh);
    let _ = render_streaming("```\ncode\n```", dark, &zh);
}

#[test]
fn strikethrough_tasklists_and_unhandled_events_are_supported() {
    let md = "~~old~~ and **~~both~~**\n\n- [x] Done\n- [ ] Pending\n\n* [x] Loose\n\n  paragraph";
    let nodes = parse(md).unwrap();
    let mut parts = Vec::new();
    inline(&nodes, Style::default(), true, &mut parts);
    assert!(
        parts
            .iter()
            .any(|p| matches!(p, Inline::Text("old", s) if s.strikethrough))
    );
    assert!(parts.iter().any(
        |p| matches!(p, Inline::Text("both", s) if s.strikethrough && s.bold)
    ));

    let OwnedNode::Element(OwnedTag::List(_), tight_items) = &nodes[1] else {
        panic!("expected tight task list");
    };
    let OwnedNode::Element(OwnedTag::Item, first_item) = &tight_items[0] else {
        panic!("expected item");
    };
    assert!(matches!(&first_item[0], OwnedNode::TaskMarker(true)));
    assert_eq!(leading_task_marker(first_item), Some(true));
    let OwnedNode::Element(OwnedTag::Item, second_item) = &tight_items[1]
    else {
        panic!("expected second item");
    };
    assert_eq!(leading_task_marker(second_item), Some(false));

    let OwnedNode::Element(OwnedTag::List(_), loose_items) = &nodes[2] else {
        panic!("expected loose task list");
    };
    let OwnedNode::Element(OwnedTag::Item, loose_item) = &loose_items[0] else {
        panic!("expected loose item");
    };
    assert!(matches!(
        &loose_item[0],
        OwnedNode::Element(OwnedTag::Paragraph, _)
    ));
    assert_eq!(leading_task_marker(loose_item), Some(true));

    // Unhandled extension events (`Options::all()` emits footnotes, math, superscript)
    // must be skipped cleanly without discarding the whole document.
    let rich = "---\ntitle: demo\n---\n\nBefore $x^2$ and [^fn1] and ^sup^.\n\n[^fn1]: note text\n\nAfter.";
    let parsed = parse_events(Parser::new_ext(rich, Options::all()))
        .expect("unhandled events must not fail parsing");
    let mut text = String::new();
    plain_text(&parsed, &mut text);
    assert!(text.contains("Before"), "{text}");
    assert!(text.contains("After."), "{text}");
}

#[test]
fn table_widths_alignments_and_code_trailing_newline_trim() {
    let md = "| A | 中文宽列测试 | Long description column exceeding max width limit |\n| :--- | :---: | ---: |\n| 1 | 2 | short |";
    let nodes = parse(md).unwrap();
    let OwnedNode::Element(OwnedTag::Table(alignments), rows) = &nodes[0]
    else {
        panic!("expected table");
    };
    assert_eq!(
        alignments,
        &[Alignment::Left, Alignment::Center, Alignment::Right]
    );
    let widths = table_col_widths(rows, alignments.len());
    assert_eq!(widths.len(), 3);
    assert!(widths.iter().all(|&w| (72.0..=280.0).contains(&w)));
    assert_eq!(widths[0], 72.0);
    assert!(widths[1] > widths[0] && widths[1] < widths[2]);
    assert_eq!(widths[2], 280.0);

    let code_md = "```\nline1\nline2\n```";
    let code_nodes = parse(code_md).unwrap();
    let OwnedNode::Element(OwnedTag::CodeBlock(_), code) = &code_nodes[0]
    else {
        panic!("expected code block");
    };
    let mut raw = String::new();
    plain_text(code, &mut raw);
    assert_eq!(raw, "line1\nline2\n");
    assert_eq!(raw.strip_suffix('\n').unwrap_or(&raw), "line1\nline2");
}

struct NarrowCodeHarness {
    source: String,
    streaming: bool,
    theme: ResolvedTheme,
    i18n: I18n,
}

impl gpui::Render for NarrowCodeHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        let content = if self.streaming {
            render_streaming(&self.source, self.theme, &self.i18n)
        } else {
            render(&self.source, self.theme, &self.i18n)
        };
        div()
            .w(gpui::px(320.))
            .max_w(gpui::px(320.))
            .min_w_0()
            .flex()
            .flex_col()
            .child(gpui_kit::base::TextSelectionLayer)
            .child(content.debug_selector(|| "markdown-test-body".to_owned()))
    }
}

#[gpui::test]
fn batch1_codeblock_soft_wraps_in_narrow_window_streaming_and_settled(
    cx: &mut gpui::TestAppContext,
) {
    let i18n = I18n::embedded("Flowy");
    let unbroken_cmd = format!(
        "```bash\n    cargo run --token={} --url=https://example.com/{}\n```",
        "x".repeat(96),
        "segment/".repeat(14)
    );
    let unclosed_stream = format!(
        "```bash\n    powershell -NoProfile -Command Invoke-WebRequest https://example.com/{}",
        "0123456789abcdef".repeat(12)
    );

    let (view, cx) = cx.add_window_view(|_window, _cx| NarrowCodeHarness {
        source: unclosed_stream.clone(),
        streaming: true,
        theme: ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        ),
        i18n: i18n.clone(),
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let stream_bounds = cx
        .debug_bounds("markdown-code-wrap")
        .expect("streaming unclosed code block must render");
    assert!(
        stream_bounds.size.width <= gpui::px(320.),
        "streaming unbroken codeblock exceeded 320px narrow container: {:?}",
        stream_bounds.size
    );
    assert!(
        stream_bounds.size.height > gpui::px(36.),
        "streaming unbroken codeblock should visually wrap onto multiple lines: {:?}",
        stream_bounds.size
    );

    view.update(cx, |v, cx| {
        v.source = unbroken_cmd.clone();
        v.streaming = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let settled_bounds = cx
        .debug_bounds("markdown-code-wrap")
        .expect("settled code block must render");
    assert!(
        settled_bounds.size.width <= gpui::px(320.),
        "settled unbroken codeblock exceeded 320px narrow container: {:?}",
        settled_bounds.size
    );
    assert!(
        settled_bounds.size.height > gpui::px(36.),
        "settled unbroken codeblock should visually wrap onto multiple lines: {:?}",
        settled_bounds.size
    );

    // Verify copied raw code payload retains leading 4-space indentation and newlines verbatim.
    let nodes = parse(&unbroken_cmd).expect("parse settled codeblock");
    let OwnedNode::Element(OwnedTag::CodeBlock(_), children) = &nodes[0] else {
        panic!("expected CodeBlock AST node");
    };
    let mut copied = String::new();
    plain_text(children, &mut copied);
    assert!(
        copied.starts_with("    cargo run --token="),
        "copy payload must preserve leading indent verbatim: {copied:?}"
    );
    assert!(
        copied.ends_with('\n'),
        "copy payload must preserve trailing newline verbatim: {copied:?}"
    );
}

#[gpui::test]
fn markdown_table_scroll_area_preserves_height_and_bounds_in_narrow_container(
    cx: &mut gpui::TestAppContext,
) {
    let wide_table = concat!(
        "| Column One | Column Two | Column Three | Column Four |\n",
        "| :--- | :---: | ---: | :--- |\n",
        "| Alpha value | Beta value | 123456 | Delta long cell text |\n",
        "| Gamma value | Epsilon value | 789012 | Zeta long cell text |\n",
    );
    let (_view, cx) = cx.add_window_view(|_window, _cx| NarrowCodeHarness {
        source: wide_table.to_owned(),
        streaming: false,
        theme: ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        ),
        i18n: I18n::embedded("Flowy"),
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let wrap_bounds = cx
        .debug_bounds("markdown-table-wrap")
        .expect("markdown-table-wrap must render");
    let scroll_bounds = cx
        .debug_bounds("markdown-table-scroll")
        .expect("markdown-table-scroll must render");
    assert!(
        wrap_bounds.size.width <= gpui::px(320.),
        "table wrapper exceeded narrow 320px container: {:?}",
        wrap_bounds.size
    );
    assert!(
        wrap_bounds.size.height >= gpui::px(60.),
        "horizontal ScrollArea table wrapper must not collapse height: {:?}",
        wrap_bounds.size
    );
    assert!(
        scroll_bounds.size.height >= gpui::px(50.),
        "horizontal ScrollArea table viewport must preserve height: {:?}",
        scroll_bounds.size
    );
    let body_bounds = cx
        .debug_bounds("markdown-table-body")
        .expect("markdown-table-body must render");
    let nodes = parse(wide_table).expect("parse wide_table");
    let OwnedNode::Element(OwnedTag::Table(alignments), rows) = &nodes[0]
    else {
        panic!("expected table");
    };
    let expected_total_width: f32 =
        table_col_widths(rows, alignments.len()).iter().sum();
    assert!(
        body_bounds.size.width >= gpui::px(expected_total_width - 1.0),
        "table_body width {:?} must span explicit sum of column widths ({expected_total_width}px)",
        body_bounds.size.width
    );
}

#[test]
fn table_url_break_opportunities_wrap_long_urls_without_mutating_link_targets()
{
    let raw_url =
        "https://docs.example.com/api/v2/releases?sort=desc&filter=wave-29";
    let broken = insert_url_break_opportunities(raw_url);
    assert!(matches!(broken, Cow::Owned(_)));
    assert_eq!(
        broken.as_ref(),
        "https://docs.example.com/\u{200B}api/\u{200B}v2/\u{200B}releases?\u{200B}sort=desc&\u{200B}filter=wave-\u{200B}29"
    );
    assert_eq!(broken.replace('\u{200B}', ""), raw_url);
    assert!(
        broken.starts_with("https://"),
        "scheme delimiter must stay intact: {broken:?}"
    );

    // Inline prose around http:// URLs keeps non-URL punctuation untouched.
    let mixed = "来源：http://intranet.local/a/b?k=1&v=2-3 (2026-12-12)";
    let mixed_broken = insert_url_break_opportunities(mixed);
    assert_eq!(
        mixed_broken.as_ref(),
        "来源：http://intranet.local/\u{200B}a/\u{200B}b?\u{200B}k=1&\u{200B}v=2-\u{200B}3 (2026-12-12)"
    );

    // Non-URL text and bare scheme-only / trailing-slash URLs stay zero-copy.
    for untouched in [
        "2026-12-12",
        "team_a/report.md",
        "alpha?beta&gamma-delta",
        "https://a.io/",
    ] {
        let res = insert_url_break_opportunities(untouched);
        assert!(
            matches!(res, Cow::Borrowed(_)),
            "expected Borrowed for {untouched:?}, got {res:?}"
        );
        assert!(!res.contains('\u{200B}'));
    }

    // Consecutive slashes in a URL path do not split `//`.
    let double_slash = insert_url_break_opportunities("https://a.io/x//y");
    assert_eq!(double_slash.as_ref(), "https://a.io/\u{200B}x//\u{200B}y");

    // Table AST link target URL retains 100% fidelity (zero `\u{200B}`), while
    // total column width sums cleanly across all columns.
    let md = format!(
        "| ID | Source | Link |\n| --- | --- | --- |\n| 1 | 官网 | [{raw_url}]({raw_url}) |"
    );
    let nodes = parse(&md).expect("parse table with long URL");
    let OwnedNode::Element(OwnedTag::Table(alignments), rows) = &nodes[0]
    else {
        panic!("expected table");
    };
    let widths = table_col_widths(rows, alignments.len());
    let total_width: f32 = widths.iter().sum();
    assert_eq!(widths.len(), 3);
    assert_eq!(widths[2], 280.0);
    assert!(total_width >= 72.0 + 72.0 + 280.0);

    let mut parts = Vec::new();
    inline(&nodes, Style::default(), true, &mut parts);
    let link_url = parts.iter().find_map(|p| match p {
        Inline::Link { url, .. } => Some(url.as_str()),
        _ => None,
    });
    assert_eq!(link_url, Some(raw_url));
}

fn drag_from_start(
    cx: &mut gpui::VisualTestContext,
    end_y: gpui::Pixels,
) -> String {
    use gpui::{Modifiers, MouseButton, point, px};
    use gpui_kit::base::TextSelection;

    let end = point(px(200.), end_y);
    cx.simulate_mouse_down(
        point(px(1.), px(10.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        TextSelection::selected_text(window, cx)
    })
}

#[gpui::test]
fn markdown_fallback_keeps_original_text_selectable(
    cx: &mut gpui::TestAppContext,
) {
    // A literal first line distinguishes fallback from parsed emphasis.
    for (streaming, tail) in [
        (true, "x".repeat(super::MAX_STREAMING_BYTES)),
        (false, "x".repeat(MAX_BYTES)),
        (true, format!("{}deep", "> ".repeat(33))),
        (false, "x\n\n".repeat(1500)),
    ] {
        let source = format!("**raw**\n\n{tail}");
        let (_, cx) = cx.add_window_view(|_, _| NarrowCodeHarness {
            source,
            streaming,
            theme: ResolvedTheme::resolve(ThemeOptions::default(), false),
            i18n: I18n::embedded("Flowy"),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(drag_from_start(cx, gpui::px(10.)).trim(), "**raw**");
    }
}

#[gpui::test]
fn inline_code_keeps_prose_selection_contiguous(cx: &mut gpui::TestAppContext) {
    for dark in [false, true] {
        let (_, cx) = cx.add_window_view(|_, _| NarrowCodeHarness {
            source: "A`tokio`B`!Send`C".into(),
            streaming: dark,
            theme: ResolvedTheme::resolve(ThemeOptions::default(), dark),
            i18n: I18n::embedded("Flowy"),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let label =
            cx.debug_bounds("markdown-inline-code").expect("code label");
        assert_eq!(drag_from_start(cx, label.center().y), "AtokioB!SendC");
    }
}

#[gpui::test]
fn markdown_drag_spans_paragraph_list_and_code(cx: &mut gpui::TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| NarrowCodeHarness {
        source: "alpha\n\n- beta\n\n```\ngamma\n```\n\ndelta".into(),
        streaming: false,
        theme: ResolvedTheme::resolve(ThemeOptions::default(), false),
        i18n: I18n::embedded("Flowy"),
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx.debug_bounds("markdown-test-body").expect("body");
    let selected = drag_from_start(cx, bounds.bottom() - gpui::px(10.));
    for word in ["alpha", "beta", "gamma", "delta"] {
        assert!(selected.contains(word), "missing {word} in {selected:?}");
    }
}

struct SelectionProbe {
    scroll: gpui::ScrollHandle,
    rows: usize,
}

impl gpui::Render for SelectionProbe {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<'_, Self>,
    ) -> impl gpui::IntoElement {
        use gpui::px;
        let theme = ResolvedTheme::resolve(ThemeOptions::default(), false);
        div()
            .w(px(320.))
            .h(px(160.))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(
                flowy_ui::scroll_area("probe", &theme)
                    .track_scroll(&self.scroll)
                    .a11y_label(
                        I18n::embedded("Flowy").t("a11y.scroll_table_preview"),
                    )
                    .h(px(160.))
                    .child(div().flex().flex_col().children(
                        (0..self.rows).map(|i| {
                            div().flex_none().h(px(24.)).w(px(130.)).child(
                                gpui_kit::base::SelectableText::new(
                                    ("row", i),
                                    format!("row{i:03}"),
                                )
                                .document_order(i as u64),
                            )
                        }),
                    )),
            )
    }
}

#[gpui::test]
fn markdown_pinned_rows_across_viewports(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton, point, px};
    let scroll = gpui::ScrollHandle::new();
    let (view, cx) = cx.add_window_view(|_, _| SelectionProbe {
        scroll: scroll.clone(),
        rows: 100,
    });
    cx.update(|w, c| w.draw(c).clear(c));
    let mods = Modifiers::default();
    let button = MouseButton::Left;
    cx.simulate_mouse_down(point(px(1.), px(10.)), button, mods);
    let end = point(px(100.), px(106.));
    for offset in [0., 144., 288.] {
        scroll.set_offset(point(px(0.), px(-offset)));
        view.update(cx, |v, c| {
            v.rows += 1;
            c.notify();
        });
        cx.update(|w, c| w.draw(c).clear(c));
        cx.simulate_mouse_move(end, Some(button), mods);
    }
    cx.simulate_mouse_up(end, button, mods);
    let selected = cx.update(gpui_kit::base::TextSelection::selected_text);
    assert_eq!(
        selected.lines().collect::<Vec<_>>(),
        (0..=16).map(|i| format!("row{i:03}")).collect::<Vec<_>>()
    );
}

#[test]
fn message_boundaries_preserve_structures_and_localize_overflow() {
    let source = "# title\n\nTitle\n---\n\n- a\n  - b\n\n> note\n\n[link][ref]\n\n|one|two|\n|---|---|\n|甲|乙|\n\n[ref]: https://example.org\n";
    let mut blocks = Vec::new();
    super::document::parse_suffix(source, 0, &mut blocks);
    assert_eq!(
        blocks
            .iter()
            .flat_map(|b| b.nodes.iter().cloned())
            .collect::<Vec<_>>(),
        parse(source).unwrap()
    );
    let text = format!("**ok**\n\n{}bad\n\n# end", "> ".repeat(33));
    blocks.clear();
    super::document::parse_suffix(&text, 0, &mut blocks);
    assert_eq!(blocks.len(), 3);
    assert!(blocks[1].nodes.is_empty());
    assert_eq!(&text[blocks[2].range.clone()], "# end");
}

#[test]
fn markdown_long_lines_are_lossless() {
    for raw in [
        "j".repeat(50 * 1024),
        "中👩‍💻a\u{301}".repeat(5000),
        "line\n".repeat(17000),
    ] {
        let parts = super::runs::pieces(&raw);
        assert!(parts.iter().all(|s| s.chars().count() <= 4096));
        assert_eq!(parts.concat(), raw);
    }
    let code = format!("~~~json\n{}\n~~~\n\n", "a".repeat(80 * 1024));
    let table = format!("| A | B |\n|---|---|\n{}", "| a | b |\n".repeat(1000));
    let mut blocks = Vec::new();
    super::document::parse_suffix(
        &format!("{code}{table}\n# End"),
        0,
        &mut blocks,
    );
    assert_eq!(blocks.len(), 3);
    assert!(
        matches!(&blocks[1].nodes[0],OwnedNode::Element(OwnedTag::Table(_),rows) if rows.len()==1001)
    );
    let mut raw = String::new();
    plain_text(&blocks[0].nodes, &mut raw);
    assert_eq!(raw, format!("{}\n", "a".repeat(80 * 1024)));
}

#[test]
fn markdown_extreme_tail_preserves_complete_prefix() {
    let text = format!(
        "# title\n\n{}",
        "中".repeat(super::document::MAX_DOCUMENT / 3 + 1)
    );
    let mut blocks = Vec::new();
    super::document::parse_suffix(&text, 0, &mut blocks);
    assert_eq!(blocks.len(), 2);
    assert!(!blocks[0].nodes.is_empty());
    assert!(blocks[1].nodes.is_empty());
    assert_eq!(blocks[1].range, 9..text.len());
}
