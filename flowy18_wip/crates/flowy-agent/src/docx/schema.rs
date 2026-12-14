//! `create_docx` argument schema. Unknown fields are rejected.

use serde::Deserialize;
use serde_json::Value;

use crate::office_write::reject_disallowed_xml_text;

pub(super) const MAX_BLOCKS: usize = 400;
pub(super) const MAX_TABLES: usize = 40;
pub(super) const MAX_TABLE_CELLS: usize = 2_000;
pub(super) const MAX_LIST_ITEMS: usize = 1_000;
pub(super) const MAX_ANCHORS: usize = 128;
const MAX_TEXT_BYTES: usize = 512 * 1024;
const MAX_STRING_CHARS: usize = 32_767;

#[derive(Debug)]
pub(super) struct Document {
    pub title: String,
    pub blocks: Vec<Block>,
}

#[derive(Debug)]
pub(super) enum Block {
    Heading {
        level: u8,
        text: String,
        bookmark: Option<String>,
    },
    Paragraph {
        runs: Vec<TextRun>,
        bookmark: Option<String>,
    },
    List {
        ordered: bool,
        items: Vec<TextRun>,
        bookmark: Option<String>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        bookmark: Option<String>,
    },
    PageBreak,
}

impl Block {
    pub(super) fn bookmark(&self) -> Option<&str> {
        match self {
            Self::Heading { bookmark, .. }
            | Self::Paragraph { bookmark, .. }
            | Self::Table { bookmark, .. }
            | Self::List { bookmark, .. } => bookmark.as_deref(),
            Self::PageBreak => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TextRun {
    pub text: String,
    #[serde(default)]
    pub bold: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocArgs {
    path: String,
    title: String,
    blocks: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "type")]
enum BlockArgs {
    #[serde(rename = "heading")]
    Heading {
        level: u8,
        text: String,
        bookmark: Option<String>,
    },
    #[serde(rename = "paragraph")]
    Paragraph {
        text: Option<String>,
        bold: Option<bool>,
        runs: Option<Vec<TextRun>>,
        bookmark: Option<String>,
    },
    #[serde(rename = "list")]
    List {
        ordered: bool,
        items: Vec<ListItemArgs>,
        bookmark: Option<String>,
    },
    #[serde(rename = "table")]
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        bookmark: Option<String>,
    },
    #[serde(rename = "page_break")]
    PageBreak { bookmark: Option<String> },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ListItemArgs {
    Text(String),
    Rich(TextRun),
}

pub(super) fn parse(value: Value) -> Result<(String, Document), String> {
    let args: DocArgs = serde_json::from_value(value)
        .map_err(|error| format!("invalid create_docx arguments: {error}"))?;
    let mut budget = Budget::default();
    let title = args.title;
    if title.trim().is_empty() {
        return Err("title must not be blank".to_owned());
    }
    budget.account(&title)?;
    if args.blocks.len() > MAX_BLOCKS {
        return Err(format!("a document may have at most {MAX_BLOCKS} blocks"));
    }
    let mut blocks = Vec::with_capacity(args.blocks.len());
    for (index, raw) in args.blocks.into_iter().enumerate() {
        let block: BlockArgs =
            serde_json::from_value(raw).map_err(|error| {
                format!(
                    "invalid create_docx arguments: blocks[{index}]: {error}"
                )
            })?;
        let block = normalize_block(block, &mut budget)
            .map_err(|error| format!("blocks[{index}]: {error}"))?;
        if let Some(name) = block.bookmark() {
            validate_bookmark_name(name).map_err(|reason| {
                let suggested = name.replace('-', "_");
                let hint = if validate_bookmark_name(&suggested).is_ok() {
                    format!("use `{suggested}` or ")
                } else { String::new() };
                format!("blocks[{index}].bookmark: {reason}; {hint}omit bookmark for automatic naming")
            })?;
        }
        blocks.push(block);
    }
    Ok((args.path, Document { title, blocks }))
}

pub(super) fn validate_bookmark_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err("bookmark name is empty".to_owned());
    };
    if !first.is_ascii_alphabetic() {
        return Err(format!("bookmark `{name}` must start with a letter"));
    }
    if name.chars().count() > 40 {
        return Err(format!("bookmark `{name}` exceeds 40 characters"));
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Err(format!(
            "bookmark `{name}` may only use letters, digits, and underscores"
        ));
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    tables: usize,
    cells: usize,
    items: usize,
}

impl Budget {
    fn account(&mut self, text: &str) -> Result<(), String> {
        if text.chars().count() > MAX_STRING_CHARS {
            return Err(format!("text exceeds {MAX_STRING_CHARS} characters"));
        }
        reject_disallowed_xml_text(text)?;
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > MAX_TEXT_BYTES {
            return Err(format!(
                "document text exceeds {MAX_TEXT_BYTES}-byte limit"
            ));
        }
        Ok(())
    }
}

fn normalize_block(
    block: BlockArgs,
    budget: &mut Budget,
) -> Result<Block, String> {
    match block {
        BlockArgs::Heading {
            level,
            text,
            bookmark,
        } => {
            if !(1..=3).contains(&level) {
                return Err("heading level must be 1, 2, or 3".to_owned());
            }
            budget.account(&text)?;
            Ok(Block::Heading {
                level,
                text,
                bookmark,
            })
        }
        BlockArgs::Paragraph {
            text,
            bold,
            runs,
            bookmark,
        } => {
            let runs = normalize_runs(text, bold, runs, budget)?;
            Ok(Block::Paragraph { runs, bookmark })
        }
        BlockArgs::List {
            ordered,
            items,
            bookmark,
        } => {
            if items.is_empty() {
                return Err("a list needs at least one item".to_owned());
            }
            budget.items = budget.items.saturating_add(items.len());
            if budget.items > MAX_LIST_ITEMS {
                return Err(format!(
                    "a document may have at most {MAX_LIST_ITEMS} list items"
                ));
            }
            let mut normalized = Vec::with_capacity(items.len());
            for item in items {
                let run = match item {
                    ListItemArgs::Text(text) => TextRun { text, bold: false },
                    ListItemArgs::Rich(run) => run,
                };
                budget.account(&run.text)?;
                normalized.push(run);
            }
            Ok(Block::List {
                ordered,
                items: normalized,
                bookmark,
            })
        }
        BlockArgs::Table {
            headers,
            rows,
            bookmark,
        } => normalize_table(headers, rows, bookmark, budget),
        BlockArgs::PageBreak { bookmark } => {
            if bookmark.is_some() {
                return Err("page breaks cannot have a bookmark".to_owned());
            }
            Ok(Block::PageBreak)
        }
    }
}

fn normalize_runs(
    text: Option<String>,
    bold: Option<bool>,
    runs: Option<Vec<TextRun>>,
    budget: &mut Budget,
) -> Result<Vec<TextRun>, String> {
    match (text, runs) {
        (Some(text), None) => {
            budget.account(&text)?;
            Ok(vec![TextRun { text, bold: bold.unwrap_or(false) }])
        }
        (None, Some(_)) if bold.is_some() => Err(
            "paragraph bold is only valid with text; use runs[].bold for styled runs".to_owned(),
        ),
        (None, Some(runs)) => {
            if runs.is_empty() {
                return Err("paragraph runs must not be empty".to_owned());
            }
            for run in &runs {
                budget.account(&run.text)?;
            }
            Ok(runs)
        }
        (Some(_), Some(_)) => {
            Err("paragraph text and runs are mutually exclusive".to_owned())
        }
        (None, None) => Err("paragraph needs text or runs".to_owned()),
    }
}

fn normalize_table(
    headers: Vec<String>,
    mut rows: Vec<Vec<String>>,
    bookmark: Option<String>,
    budget: &mut Budget,
) -> Result<Block, String> {
    if headers.is_empty() {
        return Err("a table needs at least one header".to_owned());
    }
    budget.tables += 1;
    if budget.tables > MAX_TABLES {
        return Err(format!("a document may have at most {MAX_TABLES} tables"));
    }
    let width = headers.len();
    let mut cell_count = width;
    for row in &rows {
        if row.len() > width {
            return Err("a table row has more cells than the header".to_owned());
        }
        cell_count = cell_count.saturating_add(width);
    }
    budget.cells = budget.cells.saturating_add(cell_count);
    if budget.cells > MAX_TABLE_CELLS {
        return Err(format!(
            "a document may have at most {MAX_TABLE_CELLS} table cells"
        ));
    }
    for text in headers.iter().chain(rows.iter().flatten()) {
        budget.account(text)?;
    }
    for row in &mut rows {
        row.resize_with(width, String::new);
    }
    Ok(Block::Table {
        headers,
        rows,
        bookmark,
    })
}
