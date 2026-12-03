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
/// Characters returned in one Office page, snapped to a line when possible.
const MAX_OFFICE_PAGE_CHARS: usize = 12_000;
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

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).expect("zip file");
        let mut writer = zip::ZipWriter::new(file);
        for (name, body) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("zip entry");
            writer.write_all(body).expect("zip body");
        }
        writer.finish().expect("zip finish");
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
}
