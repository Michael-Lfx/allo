//! Bounded horizontal table preview rendering and raster byte measurement.

use flowy_ui as ui;
use gpui::{Div, RenderImage, SharedString, Stateful, div, prelude::*, px};

use crate::preview::TablePreview;

fn table_cell_units(text: &str) -> usize {
    text.lines()
        .map(|line| {
            line.chars()
                .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0)
}

pub fn render_table_preview(
    table: TablePreview<'_>,
    t: ui::ResolvedTheme,
    scroll_label: impl Into<SharedString>,
) -> Stateful<Div> {
    let TablePreview {
        headers,
        rows,
        truncated_rows,
    } = table;
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut col_widths = vec![80.0_f32; col_count];
    for (col, width) in col_widths.iter_mut().enumerate() {
        let mut max_units = headers.get(col).map_or(0, |s| table_cell_units(s));
        for row in rows {
            if let Some(cell) = row.get(col) {
                max_units = max_units.max(table_cell_units(cell));
            }
        }
        *width = (max_units as f32).mul_add(8., 24.).clamp(80., 260.);
    }
    let table_rows = div()
        .flex()
        .flex_col()
        .when(!headers.is_empty(), |col| {
            col.child(
                div()
                    .flex()
                    .bg(t.soft())
                    .border_b_1()
                    .border_color(t.hairline())
                    .children((0..col_count).map(|c| {
                        div()
                            .w(px(col_widths[c]))
                            .flex_none()
                            .px(px(10.))
                            .py(px(6.))
                            .text_size(t.caption_size())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(t.ink())
                            .whitespace_normal()
                            .when(c + 1 < col_count, |cell| {
                                cell.border_r_1().border_color(t.hairline())
                            })
                            .child(headers.get(c).cloned().unwrap_or_default())
                    })),
            )
        })
        .children(rows.iter().enumerate().map(|(row_idx, row)| {
            div()
                .flex()
                .when(row_idx + 1 < rows.len() || truncated_rows, |el| {
                    el.border_b_1().border_color(t.hairline())
                })
                .children((0..col_count).map(|c| {
                    div()
                        .w(px(col_widths[c]))
                        .flex_none()
                        .px(px(10.))
                        .py(px(6.))
                        .text_size(t.caption_size())
                        .text_color(t.ink())
                        .whitespace_normal()
                        .when(c + 1 < col_count, |cell| {
                            cell.border_r_1().border_color(t.hairline())
                        })
                        .child(row.get(c).cloned().unwrap_or_default())
                }))
        }))
        .when(truncated_rows, |col| {
            col.child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .text_size(t.caption_size())
                    .text_color(t.muted())
                    .child("…"),
            )
        });
    div()
        .id("preview-table")
        .debug_selector(|| "preview-table".to_owned())
        .w_full()
        .rounded(t.radius_card())
        .bg(t.card())
        .border_1()
        .border_color(t.hairline())
        .overflow_hidden()
        .child(
            ui::scroll_area("preview-table-scroll", &t)
                .horizontal()
                .a11y_label(scroll_label)
                .debug_selector(|| "preview-table-scroll".to_owned())
                .w_full()
                .viewport_style(|s| s.pb(px(14.)))
                .child(table_rows),
        )
}

pub(super) fn raster_bytes(image: &RenderImage) -> usize {
    image.as_bytes(0).map_or(0, <[u8]>::len)
}
