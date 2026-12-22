//! Inline Markdown layout, display width estimation, safe link filtering,
//! text-run highlight conversion, and streaming fence normalization.

use std::borrow::Cow;
use std::ops::Range;

use gpui::{Div, HighlightStyle, TextRun, div, prelude::*};
use gpui_kit::base::SelectableText;
use url::Url;

use super::ast::{OwnedNode, OwnedTag};

#[derive(Clone, Copy, Default)]
pub(super) struct Style {
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) code: bool,
    pub(super) strikethrough: bool,
}

pub(super) enum Inline<'a> {
    Text(&'a str, Style),
    Link { label: String, url: Url },
    Break,
}

fn web_address(raw: &str) -> Option<Url> {
    if !raw.starts_with("https://") && !raw.starts_with("http://") {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub(super) fn plain_text(nodes: &[OwnedNode], text: &mut String) {
    for node in nodes {
        match node {
            OwnedNode::Text(part) | OwnedNode::InlineCode(part) => {
                text.push_str(part);
            }
            OwnedNode::Element(_, children) => plain_text(children, text),
            OwnedNode::Break => text.push('\n'),
            OwnedNode::TaskMarker(_) | OwnedNode::Rule => (),
        }
    }
}

const fn char_display_width(ch: char) -> usize {
    match ch as u32 {
        0x1100..=0x115F
        | 0x2329..=0x232A
        | 0x2E80..=0x303E
        | 0x3040..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE19
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1FAFF
        | 0x20000..=0x3FFFF => 2,
        _ => 1,
    }
}

fn text_display_width(text: &str) -> usize {
    text.lines()
        .map(|line| line.chars().map(char_display_width).sum::<usize>())
        .max()
        .unwrap_or(0)
}

pub(super) fn table_col_widths(
    children: &[OwnedNode],
    min_cols: usize,
) -> Vec<f32> {
    let mut max_units = vec![0usize; min_cols];
    let mut buf = String::new();
    for row in children {
        let OwnedNode::Element(OwnedTag::TableHead | OwnedTag::TableRow, cells) =
            row
        else {
            continue;
        };
        let mut col_idx = 0usize;
        for cell in cells {
            let OwnedNode::Element(OwnedTag::TableCell, content) = cell else {
                continue;
            };
            buf.clear();
            plain_text(content, &mut buf);
            // Reserve both sides of each inline code label in the column estimate.
            let padding = content
                .iter()
                .filter(|node| matches!(node, OwnedNode::InlineCode(_)))
                .count()
                * 2;
            let width = text_display_width(&buf) + padding;
            if col_idx >= max_units.len() {
                max_units.resize(col_idx + 1, 0);
            }
            max_units[col_idx] = max_units[col_idx].max(width);
            col_idx += 1;
        }
    }
    max_units
        .into_iter()
        .map(|units| (units as f32).mul_add(8., 24.).clamp(72., 280.))
        .collect()
}

/// Inserts zero-width break opportunities (`\u{200B}`) after `/`, `?`, `&`, and
/// `-` inside `http://` / `https://` URLs so narrow table cells can wrap long
/// unspaced links without clipping or mutating the click/copy target URL.
pub(super) fn insert_url_break_opportunities(text: &str) -> Cow<'_, str> {
    if !text.contains("http://") && !text.contains("https://") {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut cursor = 0;
    let mut inserted = false;
    while cursor < text.len() {
        let rest = &text[cursor..];
        let next_url = [
            rest.find("http://").map(|i| (i, "http://".len())),
            rest.find("https://").map(|i| (i, "https://".len())),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|&(idx, _)| idx);
        let Some((rel_start, scheme_len)) = next_url else {
            out.push_str(rest);
            break;
        };
        let url_start = cursor + rel_start;
        out.push_str(&text[cursor..url_start]);
        let after_scheme_start = url_start + scheme_len;
        let url_tail = &text[after_scheme_start..];
        let tail_len =
            url_tail.find(char::is_whitespace).unwrap_or(url_tail.len());
        let url_end = after_scheme_start + tail_len;
        out.push_str(&text[url_start..after_scheme_start]);
        let body = &text[after_scheme_start..url_end];
        let mut chars = body.chars().peekable();
        while let Some(ch) = chars.next() {
            out.push(ch);
            if matches!(ch, '/' | '?' | '&' | '-')
                && let Some(&next_ch) = chars.peek()
                && next_ch != '\u{200B}'
                && !(ch == '/' && next_ch == '/')
            {
                out.push('\u{200B}');
                inserted = true;
            }
        }
        cursor = url_end;
    }
    if inserted {
        Cow::Owned(out)
    } else {
        Cow::Borrowed(text)
    }
}

pub(super) fn leading_task_marker(nodes: &[OwnedNode]) -> Option<bool> {
    match nodes.first()? {
        OwnedNode::TaskMarker(checked) => Some(*checked),
        OwnedNode::Element(OwnedTag::Paragraph, children) => {
            match children.first()? {
                OwnedNode::TaskMarker(checked) => Some(*checked),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn inline<'a>(
    nodes: &'a [OwnedNode],
    style: Style,
    links_enabled: bool,
    output: &mut Vec<Inline<'a>>,
) {
    let mut skip_task = false;
    inline_inner(nodes, style, links_enabled, &mut skip_task, output);
}

pub(super) fn inline_inner<'a>(
    nodes: &'a [OwnedNode],
    style: Style,
    links_enabled: bool,
    skip_task: &mut bool,
    output: &mut Vec<Inline<'a>>,
) {
    for node in nodes {
        match node {
            OwnedNode::Text(text) => output.push(Inline::Text(text, style)),
            OwnedNode::InlineCode(text) => output.push(Inline::Text(
                text,
                Style {
                    code: true,
                    ..style
                },
            )),
            OwnedNode::TaskMarker(checked) => {
                if *skip_task {
                    *skip_task = false;
                } else {
                    output.push(Inline::Text(
                        if *checked { "☑ " } else { "☐ " },
                        style,
                    ));
                }
            }
            OwnedNode::Break => output.push(Inline::Break),
            OwnedNode::Element(OwnedTag::Strong, children) => inline_inner(
                children,
                Style {
                    bold: true,
                    ..style
                },
                links_enabled,
                skip_task,
                output,
            ),
            OwnedNode::Element(OwnedTag::Emphasis, children) => inline_inner(
                children,
                Style {
                    italic: true,
                    ..style
                },
                links_enabled,
                skip_task,
                output,
            ),
            OwnedNode::Element(OwnedTag::Strikethrough, children) => {
                inline_inner(
                    children,
                    Style {
                        strikethrough: true,
                        ..style
                    },
                    links_enabled,
                    skip_task,
                    output,
                );
            }
            OwnedNode::Element(OwnedTag::Link { dest_url }, children) => {
                if links_enabled && let Some(url) = web_address(dest_url) {
                    let mut label = String::new();
                    plain_text(children, &mut label);
                    if !label.is_empty() {
                        output.push(Inline::Link { label, url });
                    }
                } else {
                    inline_inner(
                        children,
                        style,
                        links_enabled,
                        skip_task,
                        output,
                    );
                }
            }
            OwnedNode::Element(OwnedTag::Image, children) => {
                // Images only contribute their alternative text.
                inline_inner(children, style, false, skip_task, output);
            }
            OwnedNode::Element(_, children) => {
                inline_inner(children, style, links_enabled, skip_task, output);
            }
            OwnedNode::Rule => (),
        }
    }
}

fn text_runs_to_highlights(
    runs: Vec<TextRun>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut offset = 0usize;
    let mut highlights = Vec::with_capacity(runs.len());
    for run in runs {
        let end = offset + run.len;
        highlights.push((
            offset..end,
            HighlightStyle {
                color: Some(run.color),
                font_weight: Some(run.font.weight),
                font_style: Some(run.font.style),
                background_color: run.background_color,
                underline: run.underline,
                strikethrough: run.strikethrough,
                fade_out: None,
            },
        ));
        offset = end;
    }
    highlights
}

pub(super) fn append_text(
    parent: Div,
    text: &mut String,
    runs: &mut Vec<TextRun>,
    id: usize,
    interactive: bool,
    scope: Option<&super::runs::Scope>,
    theme: &flowy_ui::ResolvedTheme,
) -> Div {
    if text.is_empty() {
        return parent;
    }
    let text = std::mem::take(text);
    let runs = std::mem::take(runs);
    let selectable = if runs.iter().any(|run| run.background_color.is_some())
        && super::runs::pieces(&text).len() == 1
    {
        super::runs::InlineFlow {
            id,
            scope: scope.cloned(),
            theme: *theme,
            text: text.clone(),
            runs,
        }
        .into_any_element()
    } else if let Some(scope) = scope {
        super::runs::Run {
            scope: scope.clone(),
            id,
            text: text.clone(),
            styles: text_runs_to_highlights(runs),
        }
        .into_any_element()
    } else {
        SelectableText::new(("markdown-text", id), text.clone())
            .highlights(text_runs_to_highlights(runs))
            .into_any_element()
    };
    let wrapper = div().max_w_full().min_w_0().cursor_text();
    if interactive {
        let aria_label = if text.contains('\u{200B}') {
            text.replace('\u{200B}', "")
        } else {
            text
        };
        parent.child(
            wrapper
                .id(("markdown-text-wrap", id))
                .role(gpui::Role::Label)
                .aria_label(aria_label)
                .child(selectable),
        )
    } else {
        parent.child(wrapper.child(selectable))
    }
}

/// Closes an unclosed `CommonMark` fenced code block (` ``` ` or `~~~`, up to 3
/// leading spaces) on an owned copy so streaming code blocks do not flash as
/// plain text until the closing fence arrives.
pub(super) fn close_unclosed_fence(source: &str) -> Cow<'_, str> {
    let mut open: Option<(u8, usize)> = None;
    for line in source.lines() {
        let bytes = line.as_bytes();
        let indent = bytes.iter().take_while(|&&b| b == b' ').count();
        if indent > 3 {
            continue;
        }
        let rest = &bytes[indent..];
        let Some(&marker) = rest.first() else {
            continue;
        };
        if marker != b'`' && marker != b'~' {
            continue;
        }
        let run_len = rest.iter().take_while(|&&b| b == marker).count();
        if run_len < 3 {
            continue;
        }
        let after = &rest[run_len..];
        match open {
            None => {
                // CommonMark forbids backticks in a backtick fence info string
                // (e.g. single-line inline code ```` ```foo``` ````).
                if marker == b'`' && after.contains(&b'`') {
                    continue;
                }
                open = Some((marker, run_len));
            }
            Some((open_marker, open_len)) => {
                if marker == open_marker
                    && run_len >= open_len
                    && after.iter().all(u8::is_ascii_whitespace)
                {
                    open = None;
                }
            }
        }
    }
    if let Some((marker, len)) = open {
        let mut closed = String::with_capacity(source.len() + len + 2);
        closed.push_str(source);
        if !closed.ends_with('\n') {
            closed.push('\n');
        }
        for _ in 0..len {
            closed.push(char::from(marker));
        }
        Cow::Owned(closed)
    } else {
        Cow::Borrowed(source)
    }
}
