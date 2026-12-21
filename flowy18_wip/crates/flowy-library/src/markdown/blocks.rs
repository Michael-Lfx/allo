//! Markdown block, prose, list, code-block, blockquote, and table GPUI rendering.

use std::borrow::Cow;
use std::cell::Cell;

use flowy_i18n::I18n;
use flowy_ui::{self as theme, Clickable as _, ResolvedTheme};
use gpui::{
    AnyElement, Div, Font, Hsla, Rgba, StrikethroughStyle, StyledText, TextRun,
    UnderlineStyle, div, prelude::*, px,
};
use gpui_kit::base::SelectableText;
use pulldown_cmark::Alignment;

use super::ast::{OwnedCodeBlockKind, OwnedNode, OwnedTag};
use super::inline::{
    Inline, Style, append_text, inline_inner, insert_url_break_opportunities,
    leading_task_marker, plain_text, table_col_widths,
};

pub(super) struct Renderer<'a> {
    theme: &'a ResolvedTheme,
    i18n: &'a I18n,
    interactive: bool,
    next_control: Cell<usize>,
    pub(super) scope: Option<super::runs::Scope>,
    pub(super) widths: Option<&'a [f32]>,
}

impl<'a> Renderer<'a> {
    pub(super) const fn new(
        theme: &'a ResolvedTheme,
        i18n: &'a I18n,
        interactive: bool,
    ) -> Self {
        Self {
            theme,
            i18n,
            interactive,
            next_control: Cell::new(0),
            scope: None,
            widths: None,
        }
    }
}

impl Renderer<'_> {
    fn body_font(&self) -> Font {
        theme::ui_font_for_locale(self.i18n.locale().code())
    }

    fn control(&self) -> usize {
        let id = self.next_control.get();
        self.next_control.set(id + 1);
        id
    }

    fn copy(&self, key: &str, text: String) -> impl IntoElement {
        theme::IconButton::new(
            ("markdown-copy", self.control()),
            self.i18n.t(key),
            theme::icons::copy().size(px(13.)),
        )
        .size(theme::ControlSize::Small)
        .theme(*self.theme)
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                text.clone(),
            ));
        })
    }

    fn task_checkbox(&self, checked: bool) -> AnyElement {
        let box_el = div()
            .w(px(14.))
            .h(px(14.))
            .mt(px(3.))
            .flex_none()
            .rounded(px(3.))
            .border_1()
            .flex()
            .items_center()
            .justify_center();
        if checked {
            box_el
                .border_color(self.theme.accent())
                .bg(self.theme.accent())
                .child(
                    theme::icons::check()
                        .size(px(10.))
                        .text_color(self.theme.on_accent()),
                )
                .into_any_element()
        } else {
            box_el.border_color(self.theme.muted()).into_any_element()
        }
    }

    fn prose(&self, nodes: &[OwnedNode], body_font: &Font, color: Rgba) -> Div {
        let mut skip_task = false;
        self.prose_inner(nodes, body_font, color, &mut skip_task, false)
    }

    fn table_cell_prose(
        &self,
        nodes: &[OwnedNode],
        body_font: &Font,
        color: Rgba,
    ) -> Div {
        let mut skip_task = false;
        self.prose_inner(nodes, body_font, color, &mut skip_task, true)
    }

    fn prose_inner(
        &self,
        nodes: &[OwnedNode],
        body_font: &Font,
        color: Rgba,
        skip_task: &mut bool,
        break_long_urls: bool,
    ) -> Div {
        let mut parts = Vec::new();
        inline_inner(nodes, Style::default(), true, skip_task, &mut parts);
        let mut result = div().min_w_0().whitespace_normal().flex().flex_wrap();
        let mut text = String::new();
        let mut runs = Vec::new();
        for part in parts {
            match part {
                Inline::Text(content, style) => {
                    let display = if break_long_urls {
                        insert_url_break_opportunities(content)
                    } else {
                        Cow::Borrowed(content)
                    };
                    let mut face = if style.code {
                        let mut mono = theme::mono_font();
                        mono.fallbacks.clone_from(&body_font.fallbacks);
                        mono
                    } else {
                        body_font.clone()
                    };
                    if style.bold {
                        face = face.bold();
                    }
                    if style.italic {
                        face = face.italic();
                    }
                    runs.push(TextRun {
                        len: display.len(),
                        font: face,
                        color: Hsla::from(color),
                        background_color: style
                            .code
                            .then(|| Hsla::from(self.theme.soft())),
                        strikethrough: style.strikethrough.then(|| {
                            StrikethroughStyle {
                                thickness: px(1.),
                                color: None,
                            }
                        }),
                        ..Default::default()
                    });
                    text.push_str(&display);
                }
                Inline::Link { label, url } => {
                    let display_label = if break_long_urls {
                        insert_url_break_opportunities(&label)
                    } else {
                        Cow::Borrowed(label.as_str())
                    };
                    if !self.interactive
                        || label.len() > 4096 && self.scope.is_some()
                    {
                        runs.push(TextRun {
                            len: display_label.len(),
                            font: body_font.clone(),
                            color: Hsla::from(self.theme.accent()),
                            underline: Some(UnderlineStyle::default()),
                            ..Default::default()
                        });
                        text.push_str(&display_label);
                        continue;
                    }
                    result = append_text(
                        result,
                        &mut text,
                        &mut runs,
                        self.control(),
                        self.interactive,
                        self.scope.as_ref(),
                    );
                    let display_len = display_label.len();
                    let styled = StyledText::new(display_label.into_owned())
                        .with_runs(vec![TextRun {
                            len: display_len,
                            font: body_font.clone(),
                            color: Hsla::from(self.theme.accent()),
                            underline: Some(UnderlineStyle::default()),
                            ..Default::default()
                        }]);
                    result = result.child(
                        theme::interactive(
                            ("markdown-link", self.control()),
                            label,
                            self.theme,
                        )
                        .role(gpui::Role::Link)
                        .min_w_0()
                        .max_w_full()
                        .cursor_pointer()
                        .child(styled)
                        .on_click(move |_, _, cx| cx.open_url(url.as_str())),
                    );
                }
                Inline::Break => {
                    result = append_text(
                        result,
                        &mut text,
                        &mut runs,
                        self.control(),
                        self.interactive,
                        self.scope.as_ref(),
                    );
                    result = result.child(div().w_full().h(px(0.)));
                }
            }
        }
        append_text(
            result,
            &mut text,
            &mut runs,
            self.control(),
            self.interactive,
            self.scope.as_ref(),
        )
    }

    pub(super) fn blocks(&self, nodes: &[OwnedNode]) -> Div {
        self.blocks_inner(nodes, false)
    }

    fn blocks_inner(&self, nodes: &[OwnedNode], mut skip_task: bool) -> Div {
        let mut result = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(self.theme.space(8.));
        let mut pending = None;
        for (index, node) in nodes.iter().enumerate() {
            match node {
                OwnedNode::Text(_)
                | OwnedNode::InlineCode(_)
                | OwnedNode::Break
                | OwnedNode::TaskMarker(_)
                | OwnedNode::Element(
                    OwnedTag::Strong
                    | OwnedTag::Emphasis
                    | OwnedTag::Strikethrough
                    | OwnedTag::Link { .. }
                    | OwnedTag::Image,
                    _,
                ) => {
                    pending.get_or_insert(index);
                    continue;
                }
                _ => (),
            }
            if let Some(first) = pending.take() {
                let body_font = self.body_font();
                result = result.child(self.prose_inner(
                    &nodes[first..index],
                    &body_font,
                    self.theme.ink(),
                    &mut skip_task,
                    false,
                ));
            }
            result = result.child(self.block_inner(node, &mut skip_task));
        }
        if let Some(first) = pending {
            let body_font = self.body_font();
            result = result.child(self.prose_inner(
                &nodes[first..],
                &body_font,
                self.theme.ink(),
                &mut skip_task,
                false,
            ));
        }
        result
    }

    fn block_inner(
        &self,
        node: &OwnedNode,
        skip_task: &mut bool,
    ) -> AnyElement {
        let OwnedNode::Element(tag, children) = node else {
            return theme::h_divider().theme(*self.theme).into_any_element();
        };
        match tag {
            OwnedTag::Paragraph => {
                let body_font = self.body_font();
                self.prose_inner(
                    children,
                    &body_font,
                    self.theme.ink(),
                    skip_task,
                    false,
                )
                .into_any_element()
            }
            OwnedTag::Heading { level } => {
                let heading_font = self.body_font().bold();
                let heading = self
                    .prose(children, &heading_font, self.theme.ink())
                    .text_size(px(if self.scope.is_some() {
                        [22., 20., 18., 16., 15., 14.][*level as usize - 1]
                    } else if *level as u8 <= 2 {
                        20.
                    } else {
                        16.
                    }));
                if self.interactive {
                    let mut label = String::new();
                    plain_text(children, &mut label);
                    heading
                        .id(("markdown-heading", self.control()))
                        .role(gpui::Role::Heading)
                        .aria_level(*level as usize)
                        .aria_label(label)
                        .into_any_element()
                } else {
                    heading.into_any_element()
                }
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "markdown blockquotes are the sole owner of .border_l_2()"
            )]
            OwnedTag::BlockQuote => self
                .blocks(children)
                .border_l_2()
                .border_color(self.theme.hairline())
                .pl(self.theme.space(12.))
                .into_any_element(),
            OwnedTag::List(start) => div()
                .flex()
                .flex_col()
                .gap(self.theme.space(4.))
                .children(children.iter().enumerate().filter_map(
                    |(index, item)| {
                        let OwnedNode::Element(OwnedTag::Item, inside) = item
                        else {
                            return None;
                        };
                        let task = leading_task_marker(inside);
                        let marker: AnyElement = if let Some(checked) = task {
                            self.task_checkbox(checked)
                        } else {
                            let label = start.map_or_else(
                                || "•".to_owned(),
                                |n| {
                                    format!(
                                        "{}.",
                                        n.saturating_add(index as u64)
                                    )
                                },
                            );
                            div()
                                .flex_none()
                                .child(if let Some(scope) = &self.scope {
                                    super::runs::Run {
                                        scope: scope.clone(),
                                        id: self.control(),
                                        text: label,
                                        styles: Vec::new(),
                                    }
                                    .into_any_element()
                                } else {
                                    SelectableText::new(
                                        ("markdown-marker", self.control()),
                                        label,
                                    )
                                    .into_any_element()
                                })
                                .into_any_element()
                        };
                        Some(
                            div()
                                .flex()
                                .items_start()
                                .gap(self.theme.space(8.))
                                .child(marker)
                                .child(
                                    self.blocks_inner(inside, task.is_some()),
                                ),
                        )
                    },
                ))
                .into_any_element(),
            OwnedTag::CodeBlock(kind) => {
                let mut code = String::new();
                plain_text(children, &mut code);
                let display =
                    code.strip_suffix('\n').unwrap_or(&code).to_owned();
                let language = match kind {
                    OwnedCodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or_default()
                    }
                    OwnedCodeBlockKind::Indented => "",
                };
                div()
                    .debug_selector(|| "markdown-code-wrap".to_owned())
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .max_w_full()
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft())
                    .p(self.theme.space(8.))
                    .when(self.interactive || !language.is_empty(), |block| {
                        block.child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(self.theme.muted())
                                        .child(SelectableText::new(
                                            ("markdown-lang", self.control()),
                                            language.to_owned(),
                                        )),
                                )
                                .when(self.interactive, |row| {
                                    row.child(self.copy(
                                        "markdown.copy_code",
                                        code.clone(),
                                    ))
                                }),
                        )
                    })
                    .child({
                        let code_id = self.control();
                        let code_body = if let Some(scope) = &self.scope {
                            div()
                                .font_family(theme::mono_font().family)
                                .child(super::runs::Run {
                                    scope: scope.clone(),
                                    id: code_id,
                                    text: display.clone(),
                                    styles: Vec::new(),
                                })
                                .into_any_element()
                        } else {
                            SelectableText::new(
                                ("markdown-code-body", code_id),
                                display.clone(),
                            )
                            .text_style(gpui::TextStyleRefinement {
                                font_family: Some(theme::mono_font().family),
                                ..Default::default()
                            })
                            .into_any_element()
                        };
                        let code_el = div()
                            .w_full()
                            .min_w_0()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_normal()
                            .child(code_body);
                        if self.interactive {
                            code_el
                                .id(("markdown-code", code_id))
                                .role(gpui::Role::Code)
                                .aria_label(display)
                                .into_any_element()
                        } else {
                            code_el.into_any_element()
                        }
                    })
                    .into_any_element()
            }
            OwnedTag::Table(alignments) => {
                let col_widths =
                    self.widths.filter(|w| !w.is_empty()).map_or_else(
                        || table_col_widths(children, alignments.len()),
                        <[f32]>::to_vec,
                    );
                let total_width: f32 = col_widths.iter().sum();
                let rows: Vec<_> = children
                    .iter()
                    .filter_map(|row| {
                        let OwnedNode::Element(
                            row_tag
                            @ (OwnedTag::TableHead | OwnedTag::TableRow),
                            cells,
                        ) = row
                        else {
                            return None;
                        };
                        Some((matches!(row_tag, OwnedTag::TableHead), cells))
                    })
                    .collect();
                let row_count = rows.len();
                let render_rows =
                    |renderer: &Renderer<'_>,
                     base: usize,
                     items: &[(bool, &Vec<OwnedNode>)]| {
                        let scope = renderer.scope.clone();
                        div()
                            .on_children_prepainted(move |rows, window, _| {
                                if let Some(scope) = scope.as_ref() {
                                    scope
                                        .groups
                                        .track(base, &rows, scope, window);
                                }
                            })
                            .flex()
                            .flex_col()
                            .children(items.iter().copied().enumerate().map(
                                |(row_idx, (header, cells))| {
                                    let row_idx = base + row_idx;
                                    let face = if header {
                                        renderer.body_font().bold()
                                    } else {
                                        renderer.body_font()
                                    };
                                    let has_next = row_idx + 1 < row_count;
                                    div()
                                        .debug_selector(move || {
                                            format!("markdown-row-{row_idx}")
                                        })
                                        .flex_none()
                                        .flex()
                                        .children(
                                            cells
                                                .iter()
                                                .filter_map(|node| {
                                                    let OwnedNode::Element(
                                                        OwnedTag::TableCell,
                                                        cell,
                                                    ) = node
                                                    else {
                                                        return None;
                                                    };
                                                    Some(cell)
                                                })
                                                .enumerate()
                                                .map(|(col_idx, cell)| {
                                                    let width = col_widths
                                                        .get(col_idx)
                                                        .copied()
                                                        .unwrap_or(160.);
                                                    let alignment = alignments
                                                        .get(col_idx)
                                                        .copied()
                                                        .unwrap_or(
                                                            Alignment::None,
                                                        );
                                                    let el = renderer
                                                    .table_cell_prose(
                                                        cell,
                                                        &face,
                                                        self.theme.ink(),
                                                    )
                                                    .w(px(width))
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .flex_none()
                                                    .px(self.theme.space(8.))
                                                    .py(self.theme.space(4.))
                                                    .when(has_next, |cell| {
                                                        cell.border_b_1()
                                                            .border_color(
                                                                self.theme
                                                                    .hairline(),
                                                            )
                                                    })
                                                    .when(header, |cell| {
                                                        cell.bg(self
                                                            .theme
                                                            .soft())
                                                    });
                                                    match alignment {
                                                        Alignment::Center => el
                                                            .justify_center()
                                                            .text_center(),
                                                        Alignment::Right => el
                                                            .justify_end()
                                                            .text_right(),
                                                        Alignment::Left
                                                        | Alignment::None => el
                                                            .justify_start()
                                                            .text_left(),
                                                    }
                                                }),
                                        )
                                },
                            ))
                    };
                let table_shell = div()
                    .debug_selector(|| "markdown-table-body".to_owned())
                    .flex()
                    .flex_col()
                    .min_w(px(total_width));
                let table_body = if let Some(scope) = &self.scope
                    && self.widths.is_some_and(|w| !w.is_empty())
                {
                    table_shell.children(
                        rows.chunks(super::groups::ROWS).enumerate().map(
                            |(index, chunk)| {
                                scope.groups.wrap(
                                    index,
                                    chunk.len(),
                                    |selected| {
                                        let mut group = Renderer::new(
                                            self.theme,
                                            self.i18n,
                                            self.interactive,
                                        );
                                        group.scope =
                                            Some(super::runs::Scope {
                                                selected,
                                                ..scope.clone()
                                            });
                                        group.next_control.set(index << 20);
                                        render_rows(
                                            &group,
                                            index * super::groups::ROWS,
                                            chunk,
                                        )
                                    },
                                )
                            },
                        ),
                    )
                } else {
                    table_shell.child(render_rows(self, 0, &rows))
                };
                let inner = if self.interactive || self.scope.is_some() {
                    theme::scroll_area(
                        ("markdown-table", self.control()),
                        self.theme,
                    )
                    .horizontal()
                    .a11y_label(self.i18n.t("a11y.scroll_table_preview"))
                    .debug_selector(|| "markdown-table-scroll".to_owned())
                    .w_full()
                    .viewport_style(|s| s.pb(px(12.)))
                    .child(table_body)
                    .into_any_element()
                } else {
                    div()
                        .w_full()
                        .overflow_hidden()
                        .child(table_body)
                        .into_any_element()
                };
                div()
                    .debug_selector(|| "markdown-table-wrap".to_owned())
                    .w_full()
                    .border_1()
                    .border_color(self.theme.hairline())
                    .rounded(self.theme.radius_control())
                    .overflow_hidden()
                    .child(inner)
                    .into_any_element()
            }
            _ => self.blocks(children).into_any_element(),
        }
    }
}
