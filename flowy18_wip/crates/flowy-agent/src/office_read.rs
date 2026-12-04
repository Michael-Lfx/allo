//! Host `read_file` for Word, Excel, and `PowerPoint`.
//!
//! Text files stay on the kernel reader. `.docx`, `.xlsx`, and `.pptx` are
//! read under the existing path and ZIP budgets, converted to Markdown, and
//! paged with the same `offset_line` / `max_lines` fields.
//!
//! `undoc` builds the whole Markdown string before paging. The 20 MiB file cap
//! and the shared OOXML preflight bound the archive. `.xlsx` rows are also
//! rejected when filling gaps out to the rightmost value would pass
//! [`MAX_XLSX_EXPANDED_COLUMNS`] or [`MAX_XLSX_EXPANDED_CELLS`], because that
//! fill happens inside `undoc` before any page cap. This module does not cache
//! results or stream the parse. A single line longer than
//! [`MAX_OFFICE_PAGE_CHARS`] is cut on a character boundary; later pages
//! continue at the next line, so the tail of that line is not re-read.
//! When a page leaves more lines, the model-visible text names the next
//! `offset_line`.

use std::fmt::Write as _;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use flowy_agent_core::tools::{
    BoxFuture, ToolDefinition, ToolRegistry, resolve_tool_path,
};
use flowy_agent_core::{ToolCallArgs, ToolExecutionResult, ToolRunContext};
use serde::Deserialize;
use serde_json::{Value, json};

/// Largest Office package accepted by `read_file`.
const MAX_OFFICE_READ_BYTES: u64 = 20 * 1024 * 1024;
/// Largest Office package accepted by the drawer quick preview parser.
pub const MAX_OFFICE_PREVIEW_BYTES: u64 = MAX_OFFICE_READ_BYTES;
/// Characters returned in one Office page, snapped to a line when possible.
const MAX_OFFICE_PAGE_CHARS: usize = 12_000;
/// Maximum UTF-8 character budget for drawer quick preview text/TSV payloads.
const MAX_OFFICE_PREVIEW_CHARS: usize = 32_768;
/// Maximum worksheets extracted for drawer workbook preview.
const MAX_PREVIEW_SHEETS: usize = 16;
/// Maximum data rows extracted per worksheet in drawer workbook preview.
const MAX_XLSX_PREVIEW_ROWS: usize = 200;
/// Maximum columns extracted per worksheet in drawer workbook preview.
const MAX_XLSX_PREVIEW_COLS: usize = 40;
/// Maximum UTF-8 characters kept per worksheet cell in drawer preview.
const MAX_XLSX_PREVIEW_CELL_CHARS: usize = 512;
/// Cumulative UTF-8 character budget across all rendered cells of one worksheet.
const MAX_XLSX_SHEET_TOTAL_CHARS: usize = 131_072;
/// Maximum rows extracted per embedded slide table in PPTX outline preview.
const MAX_PPTX_TABLE_ROWS: usize = 40;
/// Maximum columns extracted per embedded slide table in PPTX outline preview.
const MAX_PPTX_TABLE_COLS: usize = 16;
/// Bounded worksheet table extracted for drawer preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficeSheetTable {
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub truncated_rows: bool,
    pub truncated_cols: bool,
    pub raw_tsv: String,
}

/// Bounded, GPUI-safe preview payload for `.docx`, `.xlsx`, and `.pptx`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfficePreviewDocument {
    Docx {
        markdown: String,
        truncated: bool,
    },
    Xlsx {
        sheets: Vec<OfficeSheetTable>,
        truncated_sheets: bool,
    },
    Pptx {
        slide_count: usize,
        outline_markdown: String,
        truncated: bool,
    },
}

/// Failure classification returned by [`parse_office_preview_bytes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfficePreviewError {
    TooLarge,
    InvalidArchive,
    Unsupported,
    ParseFailed,
}
/// Rightmost value column `undoc` may fill with empty cells, counting from A.
///
/// A value in `XFD` (column `16_384`) otherwise materializes that many cells
/// in the row. 512 covers a wide sheet and stops that fill.
const MAX_XLSX_EXPANDED_COLUMNS: usize = 512;
/// Sum of those per-row widths across every worksheet.
const MAX_XLSX_EXPANDED_CELLS: usize = 100_000;
/// Decompressed worksheet XML read while measuring the grid.
const MAX_XLSX_SHEET_XML_BYTES: u64 = 16 * 1024 * 1024;
const LONG_LINE_SUFFIX: &str =
    "\n...[truncated: line exceeds 12000-character page]";

const READ_FILE_DESCRIPTION: &str = "Read a text file and return its full contents, or a 1-based line slice via offset_line and max_lines. Word (.docx), Excel (.xlsx), and PowerPoint (.pptx) files are returned as Markdown using the same line pagination.";

type ReadFallback = Arc<
    dyn Fn(ToolCallArgs, ToolRunContext) -> BoxFuture<ToolExecutionResult>
        + Send
        + Sync,
>;

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset_line: Option<usize>,
    #[serde(default)]
    max_lines: Option<usize>,
}

struct PagedMarkdown {
    content: String,
    returned_lines: usize,
    has_more: bool,
    truncated: bool,
}

/// Replace the kernel `read_file` with the Office-aware reader.
///
/// Callers register the builtin tools first. The replacement keeps the builtin
/// name, schema, read-only flag, and `Builtin` source, and forwards every
/// other file to the saved kernel execute function.
pub fn install_office_read_file(registry: &ToolRegistry) {
    let Some(builtin) = registry.get("read_file") else {
        return;
    };
    let fallback = Arc::clone(&builtin.execute);
    let parameters = builtin.parameters.clone();
    registry.register(Arc::new(
        ToolDefinition::new(
            "read_file",
            READ_FILE_DESCRIPTION,
            parameters,
            move |args, ctx| {
                let fallback = Arc::clone(&fallback);
                Box::pin(dispatch(fallback, args, ctx))
            },
        )
        .with_read_only(true),
    ));
}

fn office_extension(raw_path: &str) -> bool {
    Path::new(raw_path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "docx" | "xlsx" | "pptx"
            )
        })
}

async fn dispatch(
    fallback: ReadFallback,
    args: ToolCallArgs,
    ctx: ToolRunContext,
) -> ToolExecutionResult {
    let office = args
        .arguments
        .get("path")
        .and_then(Value::as_str)
        .is_some_and(office_extension);
    if !office {
        return fallback(args, ctx).await;
    }
    let parsed: ReadArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(error) => {
            return ToolExecutionResult::error(
                "INVALID_ARGS",
                error.to_string(),
            );
        }
    };
    if parsed.offset_line == Some(0) || parsed.max_lines == Some(0) {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "offset_line and max_lines must be >= 1",
        );
    }
    let start_line = parsed.offset_line.unwrap_or(1);
    let path = resolve_tool_path(&ctx, &parsed.path);
    let max_lines = parsed.max_lines;
    let path_for_join = path.clone();
    let joined = tokio::task::spawn_blocking(move || {
        read_office_page(&path, start_line, max_lines)
    })
    .await;
    match joined {
        Ok(Ok(paged)) => office_success(&path_for_join, start_line, paged),
        Ok(Err(message)) => ToolExecutionResult::error("READ_FAILED", message),
        Err(error) => ToolExecutionResult::error(
            "READ_FAILED",
            format!("cannot read {}: {error}", path_for_join.display()),
        ),
    }
}

fn office_success(
    path: &Path,
    start_line: usize,
    paged: PagedMarkdown,
) -> ToolExecutionResult {
    let next_offset_line = paged
        .has_more
        .then(|| start_line.saturating_add(paged.returned_lines));
    let content = match next_offset_line {
        Some(next) => format!(
            "{}\n...[truncated: continue with offset_line={next}]",
            paged.content
        ),
        None => paged.content,
    };
    let value = json!({
        "path": path.display().to_string(),
        "content": &content,
        "offset_line": start_line,
        "returned_lines": paged.returned_lines,
        "has_more": paged.has_more,
        "next_offset_line": next_offset_line,
        "truncated": paged.truncated,
    });
    ToolExecutionResult::success_text(content, value)
}

fn read_office_page(
    path: &Path,
    start_line: usize,
    max_lines: Option<usize>,
) -> Result<PagedMarkdown, String> {
    let bytes =
        crate::delivery::read_regular_file_bounded(path, MAX_OFFICE_READ_BYTES)
            .map_err(|error| {
                format!("cannot read {}: {error}", path.display())
            })?;
    crate::verify::preflight_ooxml_archive(&bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    guard_xlsx_expansion(path, &bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let markdown = markdown_from_ooxml(&bytes)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(page_markdown(&markdown, start_line, max_lines))
}

/// Reject an `.xlsx` whose non-empty cells sit so far right that `undoc`
/// would allocate the empty columns in between.
///
/// Other Office packages are unchanged. The check reads worksheet parts only
/// and does not call `undoc`.
fn guard_xlsx_expansion(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
    {
        return Ok(());
    }
    guard_xlsx_expansion_bytes(bytes)
}

fn guard_xlsx_expansion_bytes(bytes: &[u8]) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| format!("invalid spreadsheet archive: {error}"))?;
    let mut total = 0_usize;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|error| {
            format!("unreadable spreadsheet entry: {error}")
        })?;
        if !is_worksheet_part(entry.name()) {
            continue;
        }
        let mut buf = Vec::new();
        entry
            .take(MAX_XLSX_SHEET_XML_BYTES.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|error| format!("unreadable spreadsheet XML: {error}"))?;
        if buf.len() as u64 > MAX_XLSX_SHEET_XML_BYTES {
            return Err(format!(
                "spreadsheet XML exceeds {MAX_XLSX_SHEET_XML_BYTES}-byte budget"
            ));
        }
        let xml = String::from_utf8(buf)
            .map_err(|_| "spreadsheet XML is not UTF-8".to_owned())?;
        total = total.saturating_add(expanded_cells_in_sheet(&xml)?);
        if total > MAX_XLSX_EXPANDED_CELLS {
            return Err(format!(
                "spreadsheet grid expands past {MAX_XLSX_EXPANDED_CELLS} cells"
            ));
        }
    }
    Ok(())
}

fn is_worksheet_part(name: &str) -> bool {
    let normalized = name.replace('\\', "/");
    let path = Path::new(normalized.trim_start_matches('/'));
    let extension_ok = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"));
    let Some(parent) = path.parent().and_then(Path::to_str) else {
        return false;
    };
    let dir = parent.to_ascii_lowercase();
    extension_ok
        && (dir == "xl/worksheets" || dir.starts_with("xl/worksheets/"))
        && !dir.contains("_rels")
}

fn expanded_cells_in_sheet(xml: &str) -> Result<usize, String> {
    let document = roxmltree::Document::parse(xml)
        .map_err(|error| format!("spreadsheet XML is invalid: {error}"))?;
    let mut total = 0_usize;
    for row in document
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "row")
    {
        let mut max_col: Option<u32> = None;
        for cell in row
            .children()
            .filter(|node| node.is_element() && node.tag_name().name() == "c")
        {
            if !cell_has_value(cell) {
                continue;
            }
            let Some(reference) = cell.attribute("r") else {
                continue;
            };
            let Some(column) = column_index(reference) else {
                continue;
            };
            max_col =
                Some(max_col.map_or(column, |current| current.max(column)));
        }
        let Some(column) = max_col else {
            continue;
        };
        let width = usize::try_from(column)
            .unwrap_or(usize::MAX)
            .saturating_add(1);
        if width > MAX_XLSX_EXPANDED_COLUMNS {
            return Err(format!(
                "spreadsheet row expands past {MAX_XLSX_EXPANDED_COLUMNS} columns"
            ));
        }
        total = total.saturating_add(width);
        if total > MAX_XLSX_EXPANDED_CELLS {
            return Err(format!(
                "spreadsheet grid expands past {MAX_XLSX_EXPANDED_CELLS} cells"
            ));
        }
    }
    Ok(total)
}

fn cell_has_value(cell: roxmltree::Node<'_, '_>) -> bool {
    cell.descendants().any(|node| {
        node.is_element()
            && matches!(node.tag_name().name(), "v" | "t" | "f")
            && node.text().is_some_and(|text| !text.trim().is_empty())
    })
}

/// `0`-based column of an `A1` reference. Columns past `XFD` are ignored,
/// matching the parser that would not place them.
fn column_index(cell_ref: &str) -> Option<u32> {
    const MAX_COLUMNS: u32 = 16_384;
    let mut column: u32 = 0;
    let mut saw_letter = false;
    for byte in cell_ref.bytes() {
        if byte.is_ascii_alphabetic() {
            saw_letter = true;
            column = column
                .checked_mul(26)?
                .checked_add(u32::from(byte.to_ascii_uppercase() - b'A' + 1))?;
            if column > MAX_COLUMNS {
                return None;
            }
        } else if byte.is_ascii_digit() {
            break;
        } else {
            return None;
        }
    }
    if !saw_letter || column == 0 {
        return None;
    }
    Some(column - 1)
}

fn markdown_from_ooxml(bytes: &[u8]) -> Result<String, String> {
    let document =
        undoc::parse_bytes(bytes).map_err(|error| error.to_string())?;
    let options = undoc::render::RenderOptions::default()
        .with_section_markers(undoc::render::SectionMarkerStyle::Comment);
    undoc::render::to_markdown(&document, &options)
        .map_err(|error| error.to_string())
}

fn page_markdown(
    markdown: &str,
    start_line: usize,
    max_lines: Option<usize>,
) -> PagedMarkdown {
    let lines: Vec<&str> = markdown.lines().collect();
    let start_idx = start_line.saturating_sub(1);
    if start_idx >= lines.len() {
        return PagedMarkdown {
            content: String::new(),
            returned_lines: 0,
            has_more: false,
            truncated: false,
        };
    }
    let line_limit = max_lines.unwrap_or(usize::MAX);
    let mut content = String::new();
    let mut used_chars = 0_usize;
    let mut returned_lines = 0_usize;
    let mut next_index = start_idx;
    let mut char_cut = false;
    for (index, line) in lines.iter().enumerate().skip(start_idx) {
        if returned_lines >= line_limit {
            break;
        }
        let line_chars = line.chars().count();
        let separator = usize::from(returned_lines > 0);
        let addition = separator.saturating_add(line_chars);
        if used_chars.saturating_add(addition) <= MAX_OFFICE_PAGE_CHARS {
            if returned_lines > 0 {
                content.push('\n');
            }
            content.push_str(line);
            used_chars = used_chars.saturating_add(addition);
            returned_lines += 1;
            next_index = index.saturating_add(1);
            continue;
        }
        if returned_lines > 0 {
            next_index = index;
            break;
        }
        content = line.chars().take(MAX_OFFICE_PAGE_CHARS).collect();
        content.push_str(LONG_LINE_SUFFIX);
        returned_lines = 1;
        next_index = index.saturating_add(1);
        char_cut = true;
        break;
    }
    let has_more = next_index < lines.len();
    PagedMarkdown {
        content,
        returned_lines,
        has_more,
        truncated: has_more || char_cut,
    }
}

/// Parses already-opened regular Office bytes into a bounded, GPUI-safe
/// quick-preview payload after enforcing ZIP-bomb and sparse-XLSX preflights.
pub fn parse_office_preview_bytes(
    ext: &str,
    bytes: &[u8],
) -> Result<OfficePreviewDocument, OfficePreviewError> {
    let normalized = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    let expected = match normalized.as_str() {
        "docx" => undoc::FormatType::Docx,
        "xlsx" => undoc::FormatType::Xlsx,
        "pptx" => undoc::FormatType::Pptx,
        _ => return Err(OfficePreviewError::Unsupported),
    };
    if bytes.len() as u64 > MAX_OFFICE_PREVIEW_BYTES {
        return Err(OfficePreviewError::TooLarge);
    }
    crate::verify::preflight_ooxml_archive(bytes)
        .map_err(|_| OfficePreviewError::InvalidArchive)?;
    if expected == undoc::FormatType::Xlsx {
        guard_xlsx_expansion_bytes(bytes)
            .map_err(|_| OfficePreviewError::InvalidArchive)?;
    }
    let detected = undoc::detect_format_from_bytes(bytes)
        .map_err(|_| OfficePreviewError::InvalidArchive)?;
    if detected != expected {
        return Err(OfficePreviewError::InvalidArchive);
    }
    let document = undoc::parse_bytes(bytes)
        .map_err(|_| OfficePreviewError::ParseFailed)?;
    match expected {
        undoc::FormatType::Docx => {
            let options = undoc::render::RenderOptions {
                section_markers: undoc::render::SectionMarkerStyle::None,
                include_images: false,
                ..undoc::render::RenderOptions::default()
            };
            let raw_markdown = undoc::render::to_markdown(&document, &options)
                .map_err(|_| OfficePreviewError::ParseFailed)?;
            let (markdown, truncated) =
                clamp_preview_chars(&raw_markdown, MAX_OFFICE_PREVIEW_CHARS);
            Ok(OfficePreviewDocument::Docx {
                markdown,
                truncated,
            })
        }
        undoc::FormatType::Xlsx => Ok(extract_xlsx_preview(&document)),
        undoc::FormatType::Pptx => Ok(extract_pptx_preview(&document)),
        _ => Err(OfficePreviewError::Unsupported),
    }
}

fn clamp_preview_chars(text: &str, max_chars: usize) -> (String, bool) {
    let mut indices = text.char_indices();
    if let Some((cutoff, _)) = indices.nth(max_chars) {
        (text[..cutoff].to_owned(), true)
    } else {
        (text.to_owned(), false)
    }
}

fn normalize_cell_text(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned()
}

fn extract_xlsx_preview(document: &undoc::Document) -> OfficePreviewDocument {
    let truncated_sheets = document.sections.len() > MAX_PREVIEW_SHEETS;
    let sheets = document
        .sections
        .iter()
        .take(MAX_PREVIEW_SHEETS)
        .map(extract_sheet_table)
        .collect();
    OfficePreviewDocument::Xlsx {
        sheets,
        truncated_sheets,
    }
}

fn bound_sheet_cell_text(raw: &str) -> (String, bool) {
    let normalized = normalize_cell_text(raw);
    let max_head = MAX_XLSX_PREVIEW_CELL_CHARS.saturating_sub(1);
    let mut indices = normalized.char_indices();
    let Some((head_cutoff, _)) = indices.nth(max_head) else {
        return (normalized, false);
    };
    if indices.next().is_none() {
        return (normalized, false);
    }
    (format!("{}\u{2026}", &normalized[..head_cutoff]), true)
}

fn extract_sheet_table(section: &undoc::Section) -> OfficeSheetTable {
    let name = section
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map_or_default(str::to_owned);
    let max_total_rows = MAX_XLSX_PREVIEW_ROWS.saturating_add(1);
    let mut extracted_rows: Vec<Vec<String>> = Vec::new();
    let mut sheet_chars = 0_usize;
    let mut budget_exhausted = false;
    let mut truncated_rows = false;
    let mut truncated_cols = false;

    for block in &section.content {
        if budget_exhausted {
            break;
        }
        match block {
            undoc::Block::Table(table) => {
                let placements = table.cell_columns();
                for (row, cols) in table.rows.iter().zip(placements.iter()) {
                    let mut grid_row: Vec<String> = Vec::new();
                    let mut row_has_overflow_value = false;
                    for (cell, &col) in row.cells.iter().zip(cols.iter()) {
                        let (value, cell_clipped) =
                            bound_sheet_cell_text(&cell.plain_text());
                        if col >= MAX_XLSX_PREVIEW_COLS {
                            if !value.is_empty() {
                                truncated_cols = true;
                                row_has_overflow_value = true;
                            }
                            continue;
                        }
                        if cell_clipped {
                            truncated_cols = true;
                        }
                        if grid_row.len() <= col {
                            grid_row.resize(col + 1, String::new());
                        }
                        grid_row[col] = value;
                    }
                    while grid_row.last().is_some_and(String::is_empty) {
                        grid_row.pop();
                    }
                    let row_chars: usize =
                        grid_row.iter().map(|cell| cell.chars().count()).sum();
                    if extracted_rows.len() >= max_total_rows {
                        if !grid_row.is_empty() || row_has_overflow_value {
                            truncated_rows = true;
                            budget_exhausted = true;
                            break;
                        }
                    } else if !extracted_rows.is_empty()
                        && sheet_chars.saturating_add(row_chars)
                            > MAX_XLSX_SHEET_TOTAL_CHARS
                    {
                        truncated_rows = true;
                        budget_exhausted = true;
                        break;
                    } else {
                        sheet_chars = sheet_chars.saturating_add(row_chars);
                        extracted_rows.push(grid_row);
                    }
                }
            }
            undoc::Block::Paragraph(para) => {
                let (text, cell_clipped) =
                    bound_sheet_cell_text(&para.plain_text());
                if !text.is_empty() {
                    if cell_clipped {
                        truncated_cols = true;
                    }
                    let row_chars = text.chars().count();
                    if extracted_rows.len() >= max_total_rows
                        || (!extracted_rows.is_empty()
                            && sheet_chars.saturating_add(row_chars)
                                > MAX_XLSX_SHEET_TOTAL_CHARS)
                    {
                        truncated_rows = true;
                        budget_exhausted = true;
                    } else {
                        sheet_chars = sheet_chars.saturating_add(row_chars);
                        extracted_rows.push(vec![text]);
                    }
                }
            }
            undoc::Block::Note { content, .. } => {
                for para in content {
                    let (text, cell_clipped) =
                        bound_sheet_cell_text(&para.plain_text());
                    if !text.is_empty() {
                        if cell_clipped {
                            truncated_cols = true;
                        }
                        let row_chars = text.chars().count();
                        if extracted_rows.len() >= max_total_rows
                            || (!extracted_rows.is_empty()
                                && sheet_chars.saturating_add(row_chars)
                                    > MAX_XLSX_SHEET_TOTAL_CHARS)
                        {
                            truncated_rows = true;
                            budget_exhausted = true;
                            break;
                        }
                        sheet_chars = sheet_chars.saturating_add(row_chars);
                        extracted_rows.push(vec![text]);
                    }
                }
            }
            _ => {}
        }
    }

    while extracted_rows.last().is_some_and(Vec::is_empty) {
        extracted_rows.pop();
    }
    if let Some(first_non_empty) =
        extracted_rows.iter().position(|row| !row.is_empty())
    {
        if first_non_empty > 0 {
            extracted_rows.drain(..first_non_empty);
        }
    } else {
        extracted_rows.clear();
    }

    let (mut headers, mut rows) = if extracted_rows.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        let first = extracted_rows.remove(0);
        if extracted_rows.len() > MAX_XLSX_PREVIEW_ROWS {
            truncated_rows = true;
            extracted_rows.truncate(MAX_XLSX_PREVIEW_ROWS);
        }
        (first, extracted_rows)
    };

    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .min(MAX_XLSX_PREVIEW_COLS);
    if col_count > 0 {
        headers.resize(col_count, String::new());
        for row in &mut rows {
            row.resize(col_count, String::new());
        }
    }

    let raw_tsv = format_bounded_tsv(&headers, &rows, MAX_OFFICE_PREVIEW_CHARS);
    OfficeSheetTable {
        name,
        headers,
        rows,
        truncated_rows,
        truncated_cols,
        raw_tsv,
    }
}

fn push_tsv_field(out: &mut String, field: &str) {
    if field.contains(['\t', '\n', '\r', '"']) {
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

fn format_bounded_tsv(
    headers: &[String],
    rows: &[Vec<String>],
    max_chars: usize,
) -> String {
    let mut out = String::new();
    let mut written_chars = 0_usize;
    let mut first_line = true;
    let all_rows = (!headers.is_empty())
        .then_some(headers)
        .into_iter()
        .chain(rows.iter().map(Vec::as_slice));

    for row in all_rows {
        let mut line = String::new();
        for (idx, cell) in row.iter().enumerate() {
            if idx > 0 {
                line.push('\t');
            }
            push_tsv_field(&mut line, cell);
        }
        if !first_line {
            out.push('\n');
            written_chars = written_chars.saturating_add(1);
        }
        first_line = false;
        written_chars = written_chars.saturating_add(line.chars().count());
        out.push_str(&line);
        if written_chars >= max_chars {
            break;
        }
    }
    clamp_preview_chars(&out, max_chars).0
}

fn collapse_single_line(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn append_outline_segment(
    out: &mut String,
    written_chars: &mut usize,
    segment: &str,
) {
    out.push_str(segment);
    *written_chars = written_chars.saturating_add(segment.chars().count());
}

fn format_slide_table_markdown(table: &undoc::Table) -> String {
    let placements = table.cell_columns();
    let mut grid: Vec<Vec<String>> = Vec::new();
    for (row, cols) in table
        .rows
        .iter()
        .zip(placements.iter())
        .take(MAX_PPTX_TABLE_ROWS)
    {
        let mut cells: Vec<String> = Vec::new();
        for (cell, &col) in row.cells.iter().zip(cols.iter()) {
            if col >= MAX_PPTX_TABLE_COLS {
                continue;
            }
            if cells.len() <= col {
                cells.resize(col + 1, String::new());
            }
            cells[col] =
                collapse_single_line(&cell.plain_text()).replace('|', "\\|");
        }
        while cells.last().is_some_and(String::is_empty) {
            cells.pop();
        }
        if !cells.is_empty() {
            grid.push(cells);
        }
    }
    if grid.is_empty() {
        return String::new();
    }
    let width = grid
        .iter()
        .map(Vec::len)
        .max()
        .unwrap_or(0)
        .min(MAX_PPTX_TABLE_COLS);
    if width == 0 {
        return String::new();
    }
    for row in &mut grid {
        row.resize(width, String::new());
    }
    let mut md = String::new();
    let _ = writeln!(md, "| {} |", grid[0].join(" | "));
    let sep = vec!["---"; width].join(" | ");
    let _ = writeln!(md, "| {sep} |");
    for row in grid.iter().skip(1) {
        let _ = writeln!(md, "| {} |", row.join(" | "));
    }
    md.trim_end().to_owned()
}

fn extract_pptx_preview(document: &undoc::Document) -> OfficePreviewDocument {
    let slide_count = document.sections.len();
    let mut outline = String::new();
    let mut written_chars = 0_usize;
    let mut hit_budget = false;

    for (idx, section) in document.sections.iter().enumerate() {
        if written_chars > MAX_OFFICE_PREVIEW_CHARS {
            hit_budget = true;
            break;
        }
        let slide_num = idx + 1;
        let default_name = format!("Slide {slide_num}");
        let mut consumed_title_idx: Option<usize> = None;
        let mut slide_title: Option<String> = None;

        for (block_idx, block) in section.content.iter().enumerate() {
            if let undoc::Block::Paragraph(para) = block
                && para.heading == undoc::HeadingLevel::H1
            {
                let candidate = collapse_single_line(&para.plain_text());
                if !candidate.is_empty() {
                    slide_title = Some(candidate);
                    consumed_title_idx = Some(block_idx);
                    break;
                }
            }
        }

        let heading_title = slide_title.or_else(|| {
            section
                .name
                .as_deref()
                .map(collapse_single_line)
                .filter(|name| !name.is_empty() && name != &default_name)
        });

        if !outline.is_empty() {
            append_outline_segment(&mut outline, &mut written_chars, "\n\n");
        }
        let heading = match heading_title {
            Some(title) => format!("## {slide_num}. {title}"),
            None => format!("## {slide_num}"),
        };
        append_outline_segment(&mut outline, &mut written_chars, &heading);

        let mut prev_was_list = false;
        for (block_idx, block) in section.content.iter().enumerate() {
            if written_chars > MAX_OFFICE_PREVIEW_CHARS {
                hit_budget = true;
                break;
            }
            if Some(block_idx) == consumed_title_idx {
                continue;
            }
            match block {
                undoc::Block::Paragraph(para) => {
                    let text = normalize_cell_text(&para.plain_text());
                    if text.is_empty() {
                        continue;
                    }
                    if let Some(list) = &para.list_info {
                        let indent =
                            "  ".repeat(usize::from(list.level.min(4)));
                        let marker = match list.list_type {
                            undoc::ListType::Numbered => "1. ",
                            _ => "- ",
                        };
                        let sep = if prev_was_list { "\n" } else { "\n\n" };
                        let line = format!(
                            "{sep}{indent}{marker}{}",
                            collapse_single_line(&text)
                        );
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            &line,
                        );
                        prev_was_list = true;
                    } else if para.heading.is_heading() {
                        let line =
                            format!("\n\n### {}", collapse_single_line(&text));
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            &line,
                        );
                        prev_was_list = false;
                    } else {
                        let line = format!("\n\n{text}");
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            &line,
                        );
                        prev_was_list = false;
                    }
                }
                undoc::Block::Table(table) => {
                    let md_table = format_slide_table_markdown(table);
                    if !md_table.is_empty() {
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            "\n\n",
                        );
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            &md_table,
                        );
                        prev_was_list = false;
                    }
                }
                undoc::Block::Note { content, .. } => {
                    for para in content {
                        let text = normalize_cell_text(&para.plain_text());
                        if !text.is_empty() {
                            let line = format!("\n\n{text}");
                            append_outline_segment(
                                &mut outline,
                                &mut written_chars,
                                &line,
                            );
                            prev_was_list = false;
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(notes) = &section.notes {
            let note_lines: Vec<String> = notes
                .iter()
                .map(|para| normalize_cell_text(&para.plain_text()))
                .filter(|text| !text.is_empty())
                .collect();
            if !note_lines.is_empty() {
                if written_chars > MAX_OFFICE_PREVIEW_CHARS {
                    hit_budget = true;
                    break;
                }
                append_outline_segment(
                    &mut outline,
                    &mut written_chars,
                    "\n\n",
                );
                for (note_idx, note_text) in note_lines.iter().enumerate() {
                    if note_idx > 0 {
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            "\n",
                        );
                    }
                    for (line_idx, line) in note_text.lines().enumerate() {
                        if line_idx > 0 {
                            append_outline_segment(
                                &mut outline,
                                &mut written_chars,
                                "\n",
                            );
                        }
                        let quoted = format!("> {line}");
                        append_outline_segment(
                            &mut outline,
                            &mut written_chars,
                            &quoted,
                        );
                    }
                }
            }
        }
    }

    let (outline_markdown, clamped) =
        clamp_preview_chars(outline.trim(), MAX_OFFICE_PREVIEW_CHARS);
    OfficePreviewDocument::Pptx {
        slide_count,
        outline_markdown,
        truncated: clamped || hit_budget,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_OFFICE_PAGE_CHARS, install_office_read_file, page_markdown,
    };
    use crate::handle::{read_only_tool_registry, tool_registry};
    use crate::pptx::write_deck;
    use flowy_agent_core::tools::{
        ToolRegistry, ToolSource, register_builtin_tools,
    };
    use flowy_agent_core::{
        CancelToken, ContentBlock, SessionOrigin, ToolCallArgs,
        ToolExecutionResult, ToolRunContext,
    };
    use serde_json::json;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use zip::write::SimpleFileOptions;

    fn scratch(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "flowy-office-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        path
    }

    fn context(root: &Path) -> ToolRunContext {
        ToolRunContext {
            signal: CancelToken::new(),
            agent_id: Some("office-test".to_owned()),
            cwd: Some(root.display().to_string()),
            todos: None,
            submission_id: None,
            session_origin: SessionOrigin::Home,
            output_root: None,
            artifact_delivery_available: false,
        }
    }

    fn installed() -> ToolRegistry {
        let registry = ToolRegistry::new();
        register_builtin_tools(&registry);
        install_office_read_file(&registry);
        registry
    }

    async fn read(
        registry: &ToolRegistry,
        root: &Path,
        arguments: serde_json::Value,
    ) -> ToolExecutionResult {
        let tool = registry.get("read_file").expect("read_file");
        (tool.execute)(
            ToolCallArgs {
                call_id: "office-read".to_owned(),
                name: "read_file".to_owned(),
                arguments,
            },
            context(root),
        )
        .await
    }

    fn write_zip_to<W: Write + std::io::Seek>(
        dest: W,
        entries: &[(&str, &[u8])],
    ) {
        let mut writer = zip::ZipWriter::new(dest);
        for (name, body) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("zip entry");
            writer.write_all(body).expect("zip body");
        }
        writer.finish().expect("zip finish");
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).expect("zip file");
        write_zip_to(file, entries);
    }

    fn assert_office_reader(registry: &ToolRegistry) {
        let names: Vec<String> = registry
            .list()
            .into_iter()
            .filter(|name| name == "read_file")
            .collect();
        assert_eq!(names, vec!["read_file".to_owned()]);
        let tool = registry.get("read_file").expect("read_file");
        assert!(tool.is_read_only());
        assert_eq!(tool.source(), &ToolSource::Builtin);
        let description = &tool.description;
        assert!(description.contains(".docx"));
        assert!(description.contains(".xlsx"));
        assert!(description.contains(".pptx"));
        assert!(tool.parameters["properties"].get("offset_line").is_some());
        assert!(tool.parameters["properties"].get("max_lines").is_some());
        assert!(tool.parameters["properties"].get("max_chars").is_none());
    }

    #[test]
    fn paging_snaps_to_newlines_and_cuts_one_overlong_line() {
        let long = "x".repeat(MAX_OFFICE_PAGE_CHARS);
        let markdown = format!("keep\n{long}\ntrail");
        let first = page_markdown(&markdown, 1, None);
        assert_eq!(first.content, "keep");
        assert_eq!(first.returned_lines, 1);
        assert!(first.has_more);
        assert!(first.truncated);

        let second = page_markdown(&markdown, 2, None);
        assert_eq!(second.content, long);
        assert!(second.has_more);
        assert!(second.truncated);

        let third = page_markdown(&markdown, 3, None);
        assert_eq!(third.content, "trail");
        assert!(!third.has_more);
        assert!(!third.truncated);

        let sliced = page_markdown("a\nb\nc", 1, Some(1));
        assert_eq!(sliced.content, "a");
        assert!(sliced.has_more);
        let rest = page_markdown("a\nb\nc", 2, Some(2));
        assert_eq!(rest.content, "b\nc");
        assert!(!rest.has_more);

        let past = page_markdown("a\nb", 5, None);
        assert_eq!(past.content, "");
        assert!(!past.has_more);
        assert!(!past.truncated);

        let overlong = "y".repeat(MAX_OFFICE_PAGE_CHARS + 10);
        let cut = page_markdown(&overlong, 1, None);
        assert_eq!(
            cut.content.chars().filter(|ch| *ch == 'y').count(),
            MAX_OFFICE_PAGE_CHARS
        );
        assert!(cut.content.contains("12000-character page"));
        assert!(cut.truncated);
        assert!(!cut.has_more);
        assert_eq!(cut.returned_lines, 1);
    }

    #[test]
    fn truncated_page_names_the_next_offset_in_model_visible_text() {
        let markdown = format!("{}\n", "word ".repeat(40)).repeat(80);
        let paged = page_markdown(&markdown, 1, None);
        assert!(paged.has_more);
        assert!(paged.truncated);
        assert!(!paged.content.contains("offset_line="));
        let result = super::office_success(Path::new("notes.docx"), 1, paged);
        let ToolExecutionResult::Success { content, value, .. } = result else {
            panic!("expected a page, got {result:?}");
        };
        let text = match content.first() {
            Some(ContentBlock::Text { text }) => text.as_str(),
            other => panic!("expected text, got {other:?}"),
        };
        let next = value["next_offset_line"].as_u64().unwrap_or(0);
        assert!(next >= 2, "next offset was {next}");
        assert!(text.contains("truncated"), "{text}");
        assert!(text.contains(&format!("offset_line={next}")), "{text}");
        assert_eq!(value["content"].as_str(), Some(text));
        assert_eq!(value["has_more"], true);
        assert_eq!(value["truncated"], true);
    }

    #[test]
    fn both_worker_registries_expose_one_builtin_read_file() {
        let dir = scratch("registry");
        assert_office_reader(&tool_registry(&dir, &dir, &[], Vec::new()));
        assert_office_reader(&read_only_tool_registry(&dir, &[], Vec::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn text_and_legacy_extensions_use_the_kernel_reader() {
        let root = scratch("text");
        std::fs::write(root.join("notes.txt"), "one\ntwo\nthree\n")
            .expect("txt");
        std::fs::write(root.join("legacy.doc"), "plain words").expect("doc");
        let registry = installed();

        let page = read(
            &registry,
            &root,
            json!({"path": "notes.txt", "max_lines": 1}),
        )
        .await;
        let ToolExecutionResult::Success { value, .. } = page else {
            panic!("text read failed: {page:?}");
        };
        assert_eq!(value["content"], "one\n");
        assert_eq!(value["has_more"], true);

        let legacy =
            read(&registry, &root, json!({"path": "legacy.doc"})).await;
        let ToolExecutionResult::Success { value, .. } = legacy else {
            panic!("legacy read failed: {legacy:?}");
        };
        assert_eq!(value["content"], "plain words");
        assert_eq!(value["truncated"], false);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn docx_and_xlsx_return_markdown_and_reject_bad_offsets() {
        let root = scratch("ooxml");
        write_zip(
            &root.join("memo.DOCX"),
            &[
                (
                    "[Content_Types].xml",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
                ),
                (
                    "_rels/.rels",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
                ),
                (
                    "word/document.xml",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Alpha line</w:t></w:r></w:p>
    <w:p><w:r><w:t>Beta line</w:t></w:r></w:p>
  </w:body>
</w:document>"#,
                ),
            ],
        );
        write_zip(
            &root.join("sales.xlsx"),
            &[
                (
                    "[Content_Types].xml",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
                ),
                (
                    "_rels/.rels",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
                ),
                (
                    "xl/workbook.xml",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Sales" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
                ),
                (
                    "xl/_rels/workbook.xml.rels",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
                ),
                (
                    "xl/worksheets/sheet1.xml",
                    br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>East region</t></is></c></row>
  </sheetData>
</worksheet>"#,
                ),
            ],
        );
        let registry = installed();
        let docx = read(&registry, &root, json!({"path": "memo.DOCX"})).await;
        let ToolExecutionResult::Success { value, .. } = docx else {
            panic!("docx read failed: {docx:?}");
        };
        let docx_text = value["content"].as_str().unwrap_or("");
        assert!(
            docx_text.contains("Alpha line"),
            "docx markdown missing paragraph: {docx_text}"
        );
        assert!(docx_text.contains("Beta line"), "{docx_text}");
        assert_eq!(value["offset_line"], 1);

        let first = read(
            &registry,
            &root,
            json!({"path": "memo.DOCX", "max_lines": 1}),
        )
        .await;
        let ToolExecutionResult::Success {
            value: first_value, ..
        } = first
        else {
            panic!("docx page failed: {first:?}");
        };
        if first_value["has_more"] == true {
            let next = first_value["next_offset_line"].as_u64().unwrap_or(0);
            assert!(next >= 2, "next page did not advance: {first_value}");
            let second = read(
                &registry,
                &root,
                json!({"path": "memo.DOCX", "offset_line": next, "max_lines": 20}),
            )
            .await;
            let ToolExecutionResult::Success {
                value: second_value,
                ..
            } = second
            else {
                panic!("docx continuation failed: {second:?}");
            };
            assert_ne!(first_value["content"], second_value["content"]);
        }

        let xlsx = read(&registry, &root, json!({"path": "sales.xlsx"})).await;
        let ToolExecutionResult::Success { value, .. } = xlsx else {
            panic!("xlsx read failed: {xlsx:?}");
        };
        let xlsx_text = value["content"].as_str().unwrap_or("");
        assert!(
            xlsx_text.contains("East region"),
            "xlsx markdown missing cell: {xlsx_text}"
        );

        let bad = read(
            &registry,
            &root,
            json!({"path": "memo.DOCX", "offset_line": 0}),
        )
        .await;
        match bad {
            ToolExecutionResult::Error { code, .. } => {
                assert_eq!(code, "INVALID_ARGS");
            }
            other @ ToolExecutionResult::Success { .. } => {
                panic!("expected invalid offset, got {other:?}")
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn pptx_from_create_deck_reads_back_title_and_body() {
        let root = scratch("pptx");
        let path = root.join("deck.pptx");
        write_deck(&path, "Quarterly review", &["pipeline grew".to_owned()])
            .expect("deck");
        let registry = installed();
        let read_back =
            read(&registry, &root, json!({"path": "deck.pptx"})).await;
        let ToolExecutionResult::Success { value, .. } = read_back else {
            panic!("pptx read failed: {read_back:?}");
        };
        let text = value["content"].as_str().unwrap_or("");
        assert!(text.contains("Quarterly review"), "{text}");
        assert!(text.contains("pipeline grew"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn sparse_xlsx_far_column_is_rejected_before_parse() {
        let root = scratch("sparse");
        let sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>near</t></is></c>
      <c r="XFD1" t="inlineStr"><is><t>far</t></is></c>
    </row>
    <row r="2">
      <c r="XFD2" t="inlineStr"><is><t>farther</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;
        write_zip(
            &root.join("sparse.xlsx"),
            &[("xl/worksheets/sheet1.xml", sheet.as_slice())],
        );
        let registry = installed();
        let refused =
            read(&registry, &root, json!({"path": "sparse.xlsx"})).await;
        match refused {
            ToolExecutionResult::Error { code, message, .. } => {
                assert_eq!(code, "READ_FAILED");
                assert!(
                    message.contains("expands past")
                        && message.contains("columns"),
                    "{message}"
                );
                assert!(message.contains("sparse.xlsx"), "{message}");
            }
            other @ ToolExecutionResult::Success { .. } => {
                panic!("expected sparse grid refusal, got {other:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn oversized_symlink_and_zip_bomb_fail_before_a_successful_read() {
        let root = scratch("limits");
        let oversized = root.join("big.docx");
        let file = std::fs::File::create(&oversized).expect("big file");
        file.set_len(super::MAX_OFFICE_READ_BYTES + 1)
            .expect("sparse size");
        drop(file);
        let registry = installed();
        let too_big = read(&registry, &root, json!({"path": "big.docx"})).await;
        match too_big {
            ToolExecutionResult::Error { code, message, .. } => {
                assert_eq!(code, "READ_FAILED");
                assert!(
                    message.contains("maximum size"),
                    "size error was {message}"
                );
                assert!(message.contains("big.docx"), "{message}");
            }
            other @ ToolExecutionResult::Success { .. } => {
                panic!("expected size refusal, got {other:?}")
            }
        }

        let bomb = root.join("bomb.docx");
        let mut xml = Vec::with_capacity(16 * 1024 * 1024 + 64);
        xml.extend_from_slice(b"<w:document>");
        xml.resize(xml.len() + 16 * 1024 * 1024 + 1, b'x');
        xml.extend_from_slice(b"</w:document>");
        write_zip(&bomb, &[("word/document.xml", xml.as_slice())]);
        let exploded =
            read(&registry, &root, json!({"path": "bomb.docx"})).await;
        match exploded {
            ToolExecutionResult::Error { code, message, .. } => {
                assert_eq!(code, "READ_FAILED");
                assert!(
                    message.contains("exceeds"),
                    "preflight error was {message}"
                );
            }
            other @ ToolExecutionResult::Success { .. } => {
                panic!("expected zip preflight refusal, got {other:?}")
            }
        }

        write_zip(
            &root.join("real.docx"),
            &[(
                "word/document.xml",
                b"<w:document><w:t>hidden</w:t></w:document>",
            )],
        );
        let link = root.join("link.docx");
        if symlink_file(&root.join("real.docx"), &link) {
            let linked =
                read(&registry, &root, json!({"path": "link.docx"})).await;
            match linked {
                ToolExecutionResult::Error { code, message, .. } => {
                    assert_eq!(code, "READ_FAILED");
                    assert!(
                        message.contains("not a regular file"),
                        "{message}"
                    );
                }
                other @ ToolExecutionResult::Success { .. } => {
                    panic!("expected symlink refusal, got {other:?}")
                }
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    fn symlink_file(original: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(original, link).expect("symlink");
            true
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_file(original, link) {
                Ok(()) => true,
                Err(error)
                    if error.kind() == std::io::ErrorKind::PermissionDenied
                        || error.raw_os_error() == Some(1314) =>
                {
                    eprintln!(
                        "symlink test unavailable without Windows link privilege: {error}"
                    );
                    false
                }
                Err(error) => {
                    panic!("could not create test file link: {error}")
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (original, link);
            false
        }
    }

    fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        write_zip_to(&mut cursor, entries);
        cursor.into_inner()
    }

    fn build_docx_bytes(body_xml: &str) -> Vec<u8> {
        let document_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">
  <w:body>{body_xml}</w:body>
</w:document>"
        );
        build_zip_bytes(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
            ),
            ("word/document.xml", document_xml.as_bytes()),
        ])
    }

    fn excel_column_letters(index_zero_based: usize) -> String {
        let mut letters = Vec::new();
        let mut n = index_zero_based + 1;
        while n > 0 {
            let rem = (n - 1) % 26;
            letters.push(char::from(b'A' + (rem as u8)));
            n = (n - 1) / 26;
        }
        letters.into_iter().rev().collect()
    }

    #[test]
    fn preview_parses_docx_markdown_and_clamps_utf8_safely() {
        let docx_bytes = build_docx_bytes(
            "<w:p><w:r><w:t>季度汇报</w:t></w:r></w:p>\
             <w:p><w:r><w:t>Key milestone reached.</w:t></w:r></w:p>",
        );

        let parsed = super::parse_office_preview_bytes("DOCX", &docx_bytes)
            .expect("docx preview");
        match parsed {
            super::OfficePreviewDocument::Docx {
                markdown,
                truncated,
            } => {
                assert!(!truncated);
                assert!(markdown.contains("季度汇报"), "{markdown}");
                assert!(
                    markdown.contains("Key milestone reached."),
                    "{markdown}"
                );
                assert!(!markdown.contains("<!--"), "{markdown}");
            }
            other => panic!("expected Docx preview, got {other:?}"),
        }

        // Oversized UTF-8 CJK text clamps cleanly at MAX_OFFICE_PREVIEW_CHARS.
        let repeated = "中".repeat(super::MAX_OFFICE_PREVIEW_CHARS + 500);
        let long_docx = build_docx_bytes(&format!(
            "<w:p><w:r><w:t>{repeated}</w:t></w:r></w:p>"
        ));
        match super::parse_office_preview_bytes("docx", &long_docx)
            .expect("long docx preview")
        {
            super::OfficePreviewDocument::Docx {
                markdown,
                truncated,
            } => {
                assert!(truncated);
                assert_eq!(
                    markdown.chars().count(),
                    super::MAX_OFFICE_PREVIEW_CHARS
                );
            }
            other => panic!("expected truncated Docx preview, got {other:?}"),
        }
    }

    #[test]
    fn preview_parses_multi_sheet_xlsx_and_enforces_row_col_and_sheet_caps() {
        let multi_sheet = build_zip_bytes(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/worksheets/sheet2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Revenue" sheetId="1" r:id="rId1"/>
    <sheet name="Notes" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Region</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Amount</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>East</t></is></c>
      <c r="B2"><v>420</v></c>
    </row>
  </sheetData>
</worksheet>"#,
            ),
            (
                "xl/worksheets/sheet2.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Owner</t></is></c></row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>Alice</t></is></c></row>
  </sheetData>
</worksheet>"#,
            ),
        ]);

        match super::parse_office_preview_bytes("xlsx", &multi_sheet)
            .expect("multi-sheet xlsx")
        {
            super::OfficePreviewDocument::Xlsx {
                sheets,
                truncated_sheets,
            } => {
                assert!(!truncated_sheets);
                assert_eq!(sheets.len(), 2);
                assert_eq!(sheets[0].name, "Revenue");
                assert_eq!(sheets[0].headers, vec!["Region", "Amount"]);
                assert_eq!(sheets[0].rows, vec![vec!["East", "420"]]);
                assert!(!sheets[0].truncated_rows);
                assert!(!sheets[0].truncated_cols);
                assert_eq!(sheets[0].raw_tsv, "Region\tAmount\nEast\t420");
                assert_eq!(sheets[1].name, "Notes");
                assert_eq!(sheets[1].headers, vec!["Owner"]);
                assert_eq!(sheets[1].rows, vec![vec!["Alice"]]);
            }
            other => panic!("expected Xlsx preview, got {other:?}"),
        }

        // >200 rows and >40 cols trigger both truncation flags cleanly.
        let mut sheet_rows_xml = String::new();
        sheet_rows_xml.push_str("<row r=\"1\">");
        for col in 0..45 {
            let col_ref = excel_column_letters(col);
            let _ = std::fmt::Write::write_fmt(
                &mut sheet_rows_xml,
                format_args!(
                    "<c r=\"{col_ref}1\" t=\"inlineStr\"><is><t>H{col}</t></is></c>"
                ),
            );
        }
        sheet_rows_xml.push_str("</row>");
        for r in 2..=205 {
            let _ = std::fmt::Write::write_fmt(
                &mut sheet_rows_xml,
                format_args!(
                    "<row r=\"{r}\"><c r=\"A{r}\" t=\"inlineStr\"><is><t>Row{r}</t></is></c><c r=\"B{r}\"><v>{r}</v></c></row>"
                ),
            );
        }
        let big_sheet_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">
  <sheetData>{sheet_rows_xml}</sheetData>
</worksheet>"
        );
        let capped_xlsx = build_zip_bytes(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="WideTall" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
            ),
            ("xl/worksheets/sheet1.xml", big_sheet_xml.as_bytes()),
        ]);

        match super::parse_office_preview_bytes("xlsx", &capped_xlsx)
            .expect("capped xlsx")
        {
            super::OfficePreviewDocument::Xlsx {
                sheets,
                truncated_sheets,
            } => {
                assert!(!truncated_sheets);
                assert_eq!(sheets.len(), 1);
                let sheet = &sheets[0];
                assert!(sheet.truncated_rows);
                assert!(sheet.truncated_cols);
                assert_eq!(sheet.headers.len(), super::MAX_XLSX_PREVIEW_COLS);
                assert_eq!(sheet.rows.len(), super::MAX_XLSX_PREVIEW_ROWS);
                assert!(
                    sheet
                        .rows
                        .iter()
                        .all(|r| r.len() == super::MAX_XLSX_PREVIEW_COLS)
                );
                assert_eq!(sheet.rows[0][0], "Row2");
            }
            other => panic!("expected capped Xlsx preview, got {other:?}"),
        }

        // Paragraph-only section falls back to single-column rows without dropping text.
        let mut fallback_section = undoc::Section::with_name(0, "Summary");
        fallback_section.add_paragraph(undoc::Paragraph::with_text("Line one"));
        fallback_section.add_paragraph(undoc::Paragraph::with_text("Line two"));
        let table = super::extract_sheet_table(&fallback_section);
        assert_eq!(table.name, "Summary");
        assert_eq!(table.headers, vec!["Line one"]);
        assert_eq!(table.rows, vec![vec!["Line two"]]);
        assert_eq!(table.raw_tsv, "Line one\nLine two");

        // Workbooks with more than MAX_PREVIEW_SHEETS sheets truncate cleanly.
        let mut many_sheets_doc = undoc::Document::new();
        for idx in 0..=(super::MAX_PREVIEW_SHEETS + 1) {
            let mut section =
                undoc::Section::with_name(idx, format!("S{}", idx + 1));
            section.add_paragraph(undoc::Paragraph::with_text("v"));
            many_sheets_doc.add_section(section);
        }
        match super::extract_xlsx_preview(&many_sheets_doc) {
            super::OfficePreviewDocument::Xlsx {
                sheets,
                truncated_sheets,
            } => {
                assert!(truncated_sheets);
                assert_eq!(sheets.len(), super::MAX_PREVIEW_SHEETS);
            }
            other => panic!("expected truncated sheet list, got {other:?}"),
        }
    }

    #[test]
    fn preview_parses_multi_slide_pptx_with_speaker_notes() {
        let pptx_bytes = build_zip_bytes(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
  <Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
  <Override PartName="/ppt/slides/slide2.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>
  <Override PartName="/ppt/notesSlides/notesSlide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>"#,
            ),
            (
                "ppt/presentation.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId1"/>
    <p:sldId id="257" r:id="rId2"/>
  </p:sldIdLst>
</p:presentation>"#,
            ),
            (
                "ppt/_rels/presentation.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#,
            ),
            (
                "ppt/slides/slide1.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Title 1"/><p:cNvSpPr/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Quarterly Outlook</a:t></a:r></a:p></p:txBody>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="3" name="Body 1"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Revenue grew 24% YoY.</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:sld>"#,
            ),
            (
                "ppt/notesSlides/notesSlide1.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:notes xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Notes Placeholder"/><p:cNvSpPr/><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Highlight Q4 enterprise deals.</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:notes>"#,
            ),
            (
                "ppt/slides/slide2.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Body 2"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
        <p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:r><a:t>Next quarter hiring plan.</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:sld>"#,
            ),
        ]);

        match super::parse_office_preview_bytes("pptx", &pptx_bytes)
            .expect("pptx preview")
        {
            super::OfficePreviewDocument::Pptx {
                slide_count,
                outline_markdown,
                truncated,
            } => {
                assert_eq!(slide_count, 2);
                assert!(!truncated);
                assert!(
                    outline_markdown.contains("## 1. Quarterly Outlook"),
                    "{outline_markdown}"
                );
                assert!(
                    outline_markdown.contains("Revenue grew 24% YoY."),
                    "{outline_markdown}"
                );
                assert!(
                    outline_markdown
                        .contains("> Highlight Q4 enterprise deals."),
                    "{outline_markdown}"
                );
                assert!(
                    outline_markdown.contains("## 2\n"),
                    "{outline_markdown}"
                );
                assert!(
                    !outline_markdown.contains("Slide 2"),
                    "untitled slides must not leak hardcoded English: {outline_markdown}"
                );
                assert!(
                    outline_markdown.contains("Next quarter hiring plan."),
                    "{outline_markdown}"
                );
            }
            other => panic!("expected Pptx preview, got {other:?}"),
        }
    }

    #[test]
    fn preview_bounds_huge_shared_string_xlsx_cells_and_sheet_budget() {
        let giant = "字".repeat(4_000);
        let shared_strings_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"1\" uniqueCount=\"1\">
  <si><t>{giant}</t></si>
</sst>"
        );
        let mut sheet_rows_xml = String::new();
        for row_num in 1..=40 {
            let _ = std::fmt::Write::write_fmt(
                &mut sheet_rows_xml,
                format_args!("<row r=\"{row_num}\">"),
            );
            for col in 0..10 {
                let col_ref = excel_column_letters(col);
                let _ = std::fmt::Write::write_fmt(
                    &mut sheet_rows_xml,
                    format_args!(
                        "<c r=\"{col_ref}{row_num}\" t=\"s\"><v>0</v></c>"
                    ),
                );
            }
            sheet_rows_xml.push_str("</row>");
        }
        let sheet_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">
  <sheetData>{sheet_rows_xml}</sheetData>
</worksheet>"
        );
        let bomb_xlsx = build_zip_bytes(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Amplified" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
</Relationships>"#,
            ),
            ("xl/sharedStrings.xml", shared_strings_xml.as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
        ]);

        match super::parse_office_preview_bytes("xlsx", &bomb_xlsx)
            .expect("shared-string workbook clamps cleanly")
        {
            super::OfficePreviewDocument::Xlsx { sheets, .. } => {
                assert_eq!(sheets.len(), 1);
                let sheet = &sheets[0];
                assert!(sheet.truncated_cols);
                assert!(sheet.truncated_rows);
                assert!(sheet.rows.len() < 39);
                let mut total_chars = 0_usize;
                for cell in sheet
                    .headers
                    .iter()
                    .chain(sheet.rows.iter().flat_map(|r| r.iter()))
                {
                    let len = cell.chars().count();
                    assert!(
                        len <= super::MAX_XLSX_PREVIEW_CELL_CHARS,
                        "cell exceeded per-cell cap: {len}"
                    );
                    assert!(
                        cell.ends_with('\u{2026}'),
                        "clipped cell must end with ellipsis"
                    );
                    total_chars += len;
                }
                assert!(
                    total_chars <= super::MAX_XLSX_SHEET_TOTAL_CHARS,
                    "total rendered sheet chars exceeded budget: {total_chars}"
                );
            }
            other => panic!("expected bounded Xlsx preview, got {other:?}"),
        }
    }

    #[test]
    fn preview_rejects_corrupt_oversized_sparse_xlsx_spoofed_and_unsupported() {
        assert_eq!(
            super::parse_office_preview_bytes("docx", b"not a zip archive"),
            Err(super::OfficePreviewError::InvalidArchive)
        );
        assert_eq!(
            super::parse_office_preview_bytes("txt", b"hello"),
            Err(super::OfficePreviewError::Unsupported)
        );
        assert_eq!(
            super::parse_office_preview_bytes("", b"hello"),
            Err(super::OfficePreviewError::Unsupported)
        );

        let oversized =
            vec![
                0_u8;
                usize::try_from(super::MAX_OFFICE_PREVIEW_BYTES + 1)
                    .expect("fits usize")
            ];
        assert_eq!(
            super::parse_office_preview_bytes("docx", &oversized),
            Err(super::OfficePreviewError::TooLarge)
        );

        let sparse_sheet =
            br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>near</t></is></c>
      <c r="XFD1" t="inlineStr"><is><t>far</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;
        let sparse_xlsx = build_zip_bytes(&[(
            "xl/worksheets/sheet1.xml",
            sparse_sheet.as_slice(),
        )]);
        assert_eq!(
            super::parse_office_preview_bytes("xlsx", &sparse_xlsx),
            Err(super::OfficePreviewError::InvalidArchive)
        );

        // Well-formed OOXML fixtures under mismatched extensions exercise `detected != expected`.
        let valid_docx =
            build_docx_bytes("<w:p><w:r><w:t>Hello</w:t></w:r></w:p>");
        assert_eq!(
            super::parse_office_preview_bytes("xlsx", &valid_docx),
            Err(super::OfficePreviewError::InvalidArchive)
        );
        assert_eq!(
            super::parse_office_preview_bytes("pptx", &valid_docx),
            Err(super::OfficePreviewError::InvalidArchive)
        );

        let valid_xlsx = build_zip_bytes(&[
            (
                "[Content_Types].xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>"#,
            ),
            (
                "_rels/.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="Only" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>ok</t></is></c></row></sheetData>
</worksheet>"#,
            ),
        ]);
        assert_eq!(
            super::parse_office_preview_bytes("docx", &valid_xlsx),
            Err(super::OfficePreviewError::InvalidArchive)
        );
    }
}
