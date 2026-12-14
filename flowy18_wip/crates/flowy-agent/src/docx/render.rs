//! Builds a `.docx` package in memory. Bookmarks sit inside the target `w:p`.

use std::collections::HashSet;
use std::io::Cursor;

use docx_rs::{
    AbstractNumbering, BreakType, Docx, IndentLevel, Level, LevelJc, LevelText,
    NumberFormat, Numbering, NumberingId, PageMargin, Paragraph, Run, Shading,
    SpecialIndentType, Start, Table, TableCell, TableCellBorder,
    TableCellBorderPosition, TableCellBorders, TableRow,
};

use super::schema::{Block, Document, MAX_ANCHORS};
use super::styles::{
    BODY_HALF_POINTS, TITLE_HALF_POINTS, body_spacing, heading_half_points,
    office_fonts,
};

pub(super) struct RenderedDoc {
    pub bytes: Vec<u8>,
    pub anchors: Vec<DocAnchor>,
    pub blocks: usize,
}

pub(super) struct DocAnchor {
    pub name: String,
    pub text: String,
}

pub(super) fn render(document: &Document) -> Result<RenderedDoc, String> {
    // Reserve explicit names before allocating any automatic ones.
    let mut reserved = HashSet::from(["doc_title".to_owned()]);
    for block in &document.blocks {
        let bookmark = match block {
            Block::Heading { bookmark, .. }
            | Block::Paragraph { bookmark, .. }
            | Block::Table { bookmark, .. }
            | Block::List { bookmark, .. } => bookmark,
            Block::PageBreak => continue,
        };
        if let Some(name) = bookmark
            && !reserved.insert(name.to_ascii_lowercase())
        {
            return Err(format!("duplicate bookmark `{name}`"));
        }
    }
    let mut names = BookmarkNames {
        reserved,
        ..BookmarkNames::default()
    };
    let title_mark = names.claim(Some("doc_title"), &document.title)?;
    let margin = PageMargin::new()
        .top(1440)
        .bottom(1440)
        .left(1440)
        .right(1440);
    let mut doc = Docx::new()
        .page_size(11_906, 16_838)
        .page_margin(margin)
        .default_fonts(office_fonts())
        .default_size(BODY_HALF_POINTS)
        .default_line_spacing(body_spacing());
    doc = doc.add_paragraph(paragraph(
        [styled_run(&document.title, TITLE_HALF_POINTS, true)],
        title_mark,
    ));
    let mut num_id = 0;
    for block in &document.blocks {
        match block {
            Block::Heading {
                level,
                text,
                bookmark,
            } => {
                let mark = names.claim(bookmark.as_deref(), text)?;
                let heading =
                    styled_run(text, heading_half_points(*level), true);
                doc = doc.add_paragraph(
                    paragraph([heading], mark)
                        .outline_lvl(usize::from(*level - 1)),
                );
            }
            Block::Paragraph { runs, bookmark } => {
                let text: String =
                    runs.iter().map(|run| run.text.as_str()).collect();
                let mark = names.claim(bookmark.as_deref(), &text)?;
                let runs = runs.iter().map(|run| {
                    styled_run(&run.text, BODY_HALF_POINTS, run.bold)
                });
                doc = doc.add_paragraph(paragraph(runs, mark));
            }
            Block::List {
                ordered,
                items,
                bookmark,
            } => {
                num_id += 1;
                let (style, numbering) = list_numbering(num_id, *ordered);
                doc =
                    doc.add_abstract_numbering(style).add_numbering(numbering);
                let mut mark = names.first_visible(
                    bookmark.as_deref(),
                    items.iter().map(|item| &item.text),
                )?;
                for item in items {
                    let run =
                        styled_run(&item.text, BODY_HALF_POINTS, item.bold);
                    let here = if item.text.trim().is_empty() {
                        None
                    } else {
                        mark.take()
                    };
                    doc = doc.add_paragraph(paragraph([run], here).numbering(
                        NumberingId::new(num_id),
                        IndentLevel::new(0),
                    ));
                }
            }
            Block::Table {
                headers,
                rows,
                bookmark,
            } => {
                let mark = names.first_visible(
                    bookmark.as_deref(),
                    headers.iter().chain(rows.iter().flatten()),
                )?;
                doc = doc.add_table(build_table(headers, rows, mark));
            }
            Block::PageBreak => {
                doc = doc.add_paragraph(
                    Paragraph::new()
                        .add_run(Run::new().add_break(BreakType::Page)),
                );
            }
        }
    }
    let mut cursor = Cursor::new(Vec::new());
    doc.build()
        .pack(&mut cursor)
        .map_err(|error| format!("docx package failed: {error}"))?;
    // The model receives explicit bookmarks first, even under a byte budget.
    names.anchors.append(&mut names.automatic);
    names.anchors.truncate(MAX_ANCHORS);
    Ok(RenderedDoc {
        bytes: cursor.into_inner(),
        anchors: names.anchors,
        blocks: document.blocks.len(),
    })
}

type Mark = (usize, String);

fn paragraph(
    runs: impl IntoIterator<Item = Run>,
    mark: Option<Mark>,
) -> Paragraph {
    let mut paragraph = Paragraph::new().line_spacing(body_spacing());
    let end = if let Some((id, name)) = mark {
        paragraph = paragraph.add_bookmark_start(id, name);
        Some(id)
    } else {
        None
    };
    for run in runs {
        paragraph = paragraph.add_run(run);
    }
    if let Some(id) = end {
        paragraph = paragraph.add_bookmark_end(id);
    }
    paragraph
}

fn styled_run(text: &str, size: usize, bold: bool) -> Run {
    let mut run = Run::new().size(size).fonts(office_fonts());
    if bold {
        run = run.bold();
    }
    push_text(run, text)
}

fn push_text(mut run: Run, text: &str) -> Run {
    for (line_index, line) in text.split('\n').enumerate() {
        if line_index > 0 {
            run = run.add_break(BreakType::TextWrapping);
        }
        for (tab_index, piece) in line.split('\t').enumerate() {
            if tab_index > 0 {
                run = run.add_tab();
            }
            if !piece.is_empty() {
                run = run.add_text(piece);
            }
        }
    }
    run
}

fn build_table(
    headers: &[String],
    rows: &[Vec<String>],
    mut mark: Option<Mark>,
) -> Table {
    let rows = std::iter::once(headers)
        .chain(rows.iter().map(Vec::as_slice))
        .enumerate()
        .map(|(index, row)| {
            let header = index == 0;
            let cells = row
                .iter()
                .map(|text| {
                    let here = if text.trim().is_empty() {
                        None
                    } else {
                        mark.take()
                    };
                    let run = styled_run(text, BODY_HALF_POINTS, header);
                    let cell = TableCell::new()
                        .add_paragraph(paragraph([run], here))
                        .set_borders(cell_borders());
                    if header {
                        cell.shading(Shading::new().fill("D6E3F0"))
                    } else {
                        cell
                    }
                })
                .collect();
            TableRow::new(cells)
        })
        .collect();
    Table::new(rows).set_grid(column_widths(headers.len()))
}

fn cell_borders() -> TableCellBorders {
    let paint =
        |position| TableCellBorder::new(position).size(4).color("A0AEC0");
    TableCellBorders::new()
        .set(paint(TableCellBorderPosition::Top))
        .set(paint(TableCellBorderPosition::Left))
        .set(paint(TableCellBorderPosition::Bottom))
        .set(paint(TableCellBorderPosition::Right))
}

fn column_widths(count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let each = 9026 / count;
    let mut widths = vec![each; count];
    if let Some(last) = widths.last_mut() {
        *last = last.saturating_add(9026 - each * count);
    }
    widths
}

fn list_numbering(id: usize, ordered: bool) -> (AbstractNumbering, Numbering) {
    let (format, text) = if ordered {
        ("decimal", "%1.")
    } else {
        ("bullet", "•")
    };
    let level = Level::new(
        0,
        Start::new(1),
        NumberFormat::new(format),
        LevelText::new(text),
        LevelJc::new("left"),
    )
    .indent(Some(720), Some(SpecialIndentType::Hanging(360)), None, None);
    (
        AbstractNumbering::new(id).add_level(level),
        Numbering::new(id, id),
    )
}

#[derive(Default)]
struct BookmarkNames {
    reserved: HashSet<String>,
    next_auto: usize,
    automatic: Vec<DocAnchor>,
    anchors: Vec<DocAnchor>,
}

impl BookmarkNames {
    fn first_visible<'a>(
        &mut self,
        name: Option<&str>,
        mut texts: impl Iterator<Item = &'a String>,
    ) -> Result<Option<Mark>, String> {
        self.claim(
            name,
            texts
                .find(|text| !text.trim().is_empty())
                .map_or("", String::as_str),
        )
    }

    fn claim(
        &mut self,
        explicit: Option<&str>,
        text: &str,
    ) -> Result<Option<Mark>, String> {
        let visible = text.trim();
        if visible.is_empty() {
            return if explicit.is_some() {
                Err("bookmark requires a non-empty paragraph".to_owned())
            } else {
                Ok(None)
            };
        }
        let name = if let Some(name) = explicit {
            name.to_owned()
        } else {
            loop {
                self.next_auto += 1;
                let candidate = format!("b{}", self.next_auto);
                if !self.reserved.contains(&candidate) {
                    break candidate;
                }
            }
        };
        let id = self.anchors.len() + self.automatic.len();
        let target = if explicit.is_some() {
            &mut self.anchors
        } else {
            &mut self.automatic
        };
        target.push(DocAnchor {
            name: name.clone(),
            text: visible.to_owned(),
        });
        Ok(Some((id, name)))
    }
}
