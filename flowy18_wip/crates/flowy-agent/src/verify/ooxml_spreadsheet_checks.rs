//! OOXML 电子表格确定性断言：类型优先日期检查、历法边界、整数分公式守恒与跨文件金额比对。

mod calculation;
mod cross_file_consistency;
mod engine;
mod formula_cache;
mod formula_functions;
#[cfg(test)]
mod precise_formula_tests;
mod precision;
pub mod static_refs;
pub use formula_functions::{formula_help, formula_support};

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;

use flowy_agent_store::CheckOutcome;

use self::cross_file_consistency::currency_from_text_or_format;
pub use self::cross_file_consistency::{
    CrossFileAmountAnchor, check_xlsx_pptx_amount_consistency,
};
pub const MAX_FORMULAS: usize = 1_024;
pub use self::calculation::{
    FormulaCellInput, FormulaCellKind, FormulaSheetInput, Scalar,
    format_excel_number, parse_cell_coords,
};
use super::four_state_engine::{
    DeterministicCheckStep, FourStateRun, PHASE_L1_STRUCTURE,
    PHASE_L2_DETERMINISTIC, run_four_state_pipeline,
};
use super::ooxml::{
    MAX_ARCHIVE_XML_BYTES, MAX_PPTX_ENTRIES, MAX_XLSX_CELLS,
    read_zip_xml_budgeted, resolve_xlsx_sheets,
};
pub use engine::{Evaluation, evaluate_checked, evaluate_with_policy};
use formula_cache::check_model_formula_cache;

#[derive(Clone, Debug, PartialEq, Eq)]
enum CellFormula {
    None,
    Inline(String),
    EmptyOrShared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CurrencyCode {
    Cny,
    Usd,
    Eur,
    Gbp,
}

#[derive(Clone, Debug)]
pub(super) struct CellRecord {
    // Physical XML row order is independent of sparse worksheet row numbers.
    row_index: usize,
    pub(super) sheet: String,
    pub(super) col: String,
    row_num: u32,
    pub(super) cell_ref: String,
    cell_type: Option<String>,
    style_idx: Option<usize>,
    has_cache: bool,
    formula: CellFormula,
    display_text: std::sync::Arc<str>,
}

#[derive(Debug)]
pub(super) struct SpreadsheetModel {
    date1904: bool,
    date_style_indices: BTreeSet<usize>,
    clock_styles: BTreeMap<usize, bool>,
    currency_by_style: BTreeMap<usize, CurrencyCode>,
    sheets_order: Vec<String>,
    cells: Vec<CellRecord>,
    index: HashMap<(String, String), usize>,
    /// Per-sheet header labels keyed by `(sheet_name_lower, col_upper)`.
    headers: HashMap<(String, String), String>,
}

impl CellRecord {
    pub(super) fn anchor_value(&self) -> std::borrow::Cow<'_, str> {
        let text = self.display_text.trim();
        if text.is_empty()
            && let CellFormula::Inline(expr) = &self.formula
        {
            return format!("={expr}").into();
        }
        text.into()
    }
    pub(super) fn is_error(&self) -> bool {
        self.cell_type.as_deref() == Some("e")
            || super::ooxml::is_excel_error_literal(&self.display_text)
    }
}
impl SpreadsheetModel {
    fn get(&self, key: &(String, String)) -> Option<&CellRecord> {
        self.index.get(key).map(|&i| &self.cells[i])
    }
    pub(super) fn rows(&self) -> impl Iterator<Item = &[CellRecord]> {
        self.cells
            .chunk_by(|a, b| a.row_index == b.row_index && a.sheet == b.sheet)
    }
}

const fn is_builtin_date_num_fmt(id: u32) -> bool {
    matches!(id, 14..=22 | 27..=36 | 45..=47 | 50..=58)
}

fn strip_format_quotes_and_brackets(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let mut in_quotes = false;
    let mut in_brackets = false;
    let mut escape = false;
    for ch in code.chars() {
        if escape {
            escape = false;
            continue;
        }
        if ch == '\\' {
            escape = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if in_quotes {
            continue;
        }
        if ch == '[' {
            in_brackets = true;
            continue;
        }
        if ch == ']' {
            in_brackets = false;
            continue;
        }
        if !in_brackets {
            out.push(ch);
        }
    }
    out
}

fn is_date_format_code(code: &str) -> bool {
    let primary = code.split(';').next().unwrap_or(code);
    let cleaned =
        strip_format_quotes_and_brackets(primary).to_ascii_lowercase();
    cleaned.contains("yy")
        || cleaned.contains("dd")
        || (cleaned.contains("mm")
            && (cleaned.contains('-') || cleaned.contains('/')))
        || primary.contains('年')
        || primary.contains('月')
        || primary.contains('日')
}

fn read_optional_zip_xml_strict(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    entry_name: &str,
    xml_budget: &mut u64,
) -> Result<Option<String>, String> {
    match archive.by_name(entry_name) {
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(err) => return Err(format!("unreadable {entry_name}: {err}")),
        Ok(_) => {}
    }
    read_zip_xml_budgeted(archive, entry_name, xml_budget)
        .map(Some)
        .ok_or_else(|| format!("oversized or invalid UTF-8 {entry_name}"))
}

type Styles = (
    BTreeSet<usize>,
    BTreeMap<usize, CurrencyCode>,
    BTreeMap<usize, bool>,
    usize,
);
fn parse_styles(styles_xml: Option<&str>) -> Result<Styles, String> {
    let mut style_count = 0;
    let mut clocks = BTreeMap::new();
    let mut date_styles = BTreeSet::new();
    let mut currencies = BTreeMap::new();
    let Some(xml) = styles_xml else {
        return Ok((date_styles, currencies, clocks, style_count));
    };
    let doc = roxmltree::Document::parse(xml)
        .map_err(|err| format!("malformed xl/styles.xml: {err}"))?;
    let mut custom_fmts: HashMap<u32, String> = HashMap::new();
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "numFmt")
    {
        if let (Some(id_raw), Some(code)) =
            (node.attribute("numFmtId"), node.attribute("formatCode"))
            && let Ok(id) = id_raw.parse::<u32>()
        {
            custom_fmts.insert(id, code.to_owned());
        }
    }
    if let Some(cell_xfs) = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "cellXfs")
    {
        for (idx, xf) in cell_xfs
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "xf")
            .enumerate()
        {
            style_count += 1;
            if let Some(fmt_id) =
                xf.attribute("numFmtId").and_then(|s| s.parse::<u32>().ok())
            {
                let custom = custom_fmts.get(&fmt_id).map(String::as_str);
                let code = custom.unwrap_or_default().to_ascii_lowercase();
                let elapsed = fmt_id == 46
                    || ["[h]", "[m]", "[s]", "[hh]", "[mm]", "[ss]"]
                        .iter()
                        .any(|token| code.contains(token));
                let cleaned = strip_format_quotes_and_brackets(&code);
                if elapsed
                    || matches!(fmt_id, 18..=21 | 45 | 47)
                    || (!is_date_format_code(&code)
                        && cleaned.contains(':')
                        && (cleaned.contains('h') || cleaned.contains('s')))
                {
                    clocks.insert(idx, elapsed);
                } else if is_builtin_date_num_fmt(fmt_id)
                    || custom.is_some_and(is_date_format_code)
                {
                    date_styles.insert(idx);
                }
                if let Some(code) = custom
                    && let Some(curr) = currency_from_text_or_format(code)
                {
                    currencies.insert(idx, curr);
                }
            }
        }
    }
    Ok((date_styles, currencies, clocks, style_count))
}

fn validate_calendar(model: &SpreadsheetModel) -> Result<(), String> {
    match check_model_dates_and_calendar(model) {
        CheckOutcome::Pass => Ok(()),
        CheckOutcome::Fail { code, detail } => {
            let (sheet, cell) = detail
                .split_once(": ")
                .and_then(|(pos, _)| pos.rsplit_once('!'))
                .unwrap_or_default();
            Err(serde_json::json!({
                "status":"blocked","stage":"preflight","side_effect":"none","issues":[{
                    "code":code,"sheet":sheet,"cell":cell,"reason":detail,
                    "next_action":"use_typed_date_or_time"
                }]
            }).to_string())
        }
        _ => Err("unverified workbook calendar".into()),
    }
}
/// Check every generated cache, then sample a bounded set of data coordinates.
/// Row labels can repeat or be blank, so only cell addresses are unambiguous.
pub fn generated_xlsx_anchors(
    bytes: &[u8],
    expected: &HashMap<(String, String), Scalar>,
    limit: usize,
) -> Result<Vec<super::DeckAnchor>, String> {
    let model = parse_spreadsheet_model(bytes)?;
    validate_calendar(&model)?;
    if !expected.is_empty()
        && !matches!(check_model_formula_cache(&model), CheckOutcome::Pass)
    {
        return Err(
            "generated formula caches did not pass independent readback".into(),
        );
    }
    for ((sheet, address), value) in expected {
        let cell = model.get(&(sheet.to_ascii_lowercase(), address.clone()));
        if !cell.is_some_and(|c| {
            matches!(c.formula, CellFormula::Inline(_))
                && c.display_text.as_ref() == value.raw()
                && c.cell_type.as_deref().unwrap_or("n") == value.kind()
        }) {
            return Err(format!(
                "{sheet}!{address}: formula cache missing or incorrect"
            ));
        }
    }

    let mut cells: Vec<_> = model
        .cells
        .into_iter()
        .filter(|cell| cell.row_num > 1 && !cell.display_text.trim().is_empty())
        .collect();
    if cells.is_empty() {
        return Err("workbook has no verifiable cells".to_owned());
    }
    let order = |a: &CellRecord, b: &CellRecord| {
        matches!(a.formula, CellFormula::None)
            .cmp(&matches!(b.formula, CellFormula::None))
            .then_with(|| a.sheet.cmp(&b.sheet))
            .then_with(|| a.row_num.cmp(&b.row_num))
            .then_with(|| a.col.cmp(&b.col))
    };
    if cells.len() > limit {
        cells.select_nth_unstable_by(limit, order);
        cells.truncate(limit);
    }
    cells.sort_unstable_by(order);
    Ok(cells
        .into_iter()
        .map(|cell| super::DeckAnchor {
            anchor: format!("{}!{}", cell.sheet, cell.cell_ref),
            value: cell.display_text.trim().to_owned(),
        })
        .collect())
}

pub fn validate_formula_caches(bytes: &[u8]) -> Result<(), String> {
    let model = parse_spreadsheet_model(bytes)?;
    validate_calendar(&model)?;
    match check_model_formula_cache(&model) {
        CheckOutcome::Pass => Ok(()),
        _ => Err("formula cache mismatch or unverifiable workbook".into()),
    }
}

pub fn scalar_lookup(node: roxmltree::Node<'_, '_>, address: &str) -> bool {
    node.attribute("t") == Some("array")
        && node.attribute("ref") == Some(address)
        && node
            .text()
            .is_some_and(|s| s.to_ascii_uppercase().contains("_XLFN.XLOOKUP("))
}
fn rich_text(node: roxmltree::Node<'_, '_>) -> String {
    node.descendants()
        .filter(|n| n.has_tag_name("t"))
        .filter_map(|n| n.text())
        .collect()
}

pub(super) fn parse_spreadsheet_model(
    bytes: &[u8],
) -> Result<SpreadsheetModel, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| format!("invalid xlsx zip archive: {err}"))?;
    if archive.len() > MAX_PPTX_ENTRIES {
        return Err(format!(
            "xlsx archive exceeds maximum entry count ({MAX_PPTX_ENTRIES})"
        ));
    }
    if archive.file_names().any(|n| {
        n.starts_with("xl/charts/chart") && n.as_bytes().ends_with(b".xml")
    }) {
        crate::office_edit::verify_charts(bytes)?;
    }
    let mut xml_budget = MAX_ARCHIVE_XML_BYTES;
    let wb_xml =
        read_zip_xml_budgeted(&mut archive, "xl/workbook.xml", &mut xml_budget)
            .ok_or_else(|| "missing or oversized xl/workbook.xml".to_owned())?;
    let wb_doc = roxmltree::Document::parse(&wb_xml)
        .map_err(|err| format!("malformed xl/workbook.xml: {err}"))?;
    let date1904 = wb_doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "workbookPr")
        .and_then(|n| n.attribute("date1904"))
        .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));

    let styles_xml = read_optional_zip_xml_strict(
        &mut archive,
        "xl/styles.xml",
        &mut xml_budget,
    )?;
    let (date_style_indices, currency_by_style, clock_styles, style_count) =
        parse_styles(styles_xml.as_deref())?;

    let shared_strings: Vec<std::sync::Arc<str>> =
        match read_optional_zip_xml_strict(
            &mut archive,
            "xl/sharedStrings.xml",
            &mut xml_budget,
        )? {
            None => Vec::new(),
            Some(xml) => {
                let doc = roxmltree::Document::parse(&xml).map_err(|err| {
                    format!("malformed xl/sharedStrings.xml: {err}")
                })?;
                doc.descendants()
                    .filter(|n| n.is_element() && n.tag_name().name() == "si")
                    .map(|n| rich_text(n).into())
                    .collect()
            }
        };

    let resolved_sheets =
        resolve_xlsx_sheets(&mut archive, &wb_doc, &mut xml_budget);
    if resolved_sheets.is_empty() {
        return Err("xlsx workbook contains no worksheets".to_owned());
    }

    let mut sheets_order = Vec::with_capacity(resolved_sheets.len());
    let mut names = BTreeSet::new();
    let mut cells = Vec::new();
    let mut index = HashMap::new();
    let mut headers = HashMap::new();

    for (sheet_title, sheet_path) in resolved_sheets {
        let sheet_xml =
            read_zip_xml_budgeted(&mut archive, &sheet_path, &mut xml_budget)
                .ok_or_else(|| format!("unreadable worksheet {sheet_path}"))?;
        let doc = roxmltree::Document::parse(&sheet_xml).map_err(|err| {
            format!("malformed worksheet {sheet_path}: {err}")
        })?;
        let mut occupied = BTreeSet::new();
        for merge in doc.descendants().filter(|n| n.has_tag_name("mergeCell")) {
            let raw = merge.attribute("ref").ok_or("merge without ref")?;
            let (a, b) = raw.split_once(':').ok_or("invalid merged range")?;
            let (c, r) = parse_cell_coords(a).ok_or("invalid merge start")?;
            let (end_col, end_row) =
                parse_cell_coords(b).ok_or("invalid merge end")?;
            if c > end_col || r > end_row || (r == end_row && c == end_col) {
                return Err(format!("invalid merge {raw}"));
            }
            for row in r..=end_row {
                for col in c..=end_col {
                    if occupied.len() >= 200_000 || !occupied.insert((row, col))
                    {
                        return Err(format!(
                            "overlapping or excessive merge {raw}"
                        ));
                    }
                }
            }
        }
        let sheet_lower = sheet_title.to_ascii_lowercase();
        if !names.insert(sheet_lower.clone()) {
            return Err(format!("duplicate sheet {sheet_title}"));
        }
        sheets_order.push(sheet_title.clone());

        for (row_idx, row) in doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "row")
            .enumerate()
        {
            let row_num = row
                .attribute("r")
                .and_then(|r| r.parse::<u32>().ok())
                .unwrap_or(row_idx as u32 + 1);
            let mut next_col = 0;
            for cell in row.children().filter(|n| n.has_tag_name("c")) {
                let (column, number) = if let Some(addr) = cell.attribute("r") {
                    parse_cell_coords(addr).ok_or_else(|| {
                        format!("invalid cell {sheet_title}!{addr}")
                    })?
                } else {
                    (next_col, row_num)
                };
                if column >= 16384 || !(1..=1_048_576).contains(&number) {
                    return Err(
                        "implicit cell reference outside worksheet".into()
                    );
                }
                next_col = column + 1;
                let col = rust_xlsxwriter::utility::column_number_to_name(
                    column as u16,
                );
                let cell_ref = format!("{col}{number}");
                let cell_type = cell.attribute("t").map(str::to_owned);
                let style_idx =
                    cell.attribute("s").and_then(|s| s.parse::<usize>().ok());
                if cell.attribute("s").is_some()
                    && style_idx.is_none_or(|s| s >= style_count.max(1))
                {
                    return Err(format!(
                        "{sheet_title}!{cell_ref}: invalid style index"
                    ));
                }
                let cached_value = cell
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "v")
                    .and_then(|n| {
                        if cell_type.as_deref() == Some("str") {
                            Some(n.text().unwrap_or_default().to_owned())
                        } else {
                            n.text()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        }
                    });
                let formula = match cell
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "f")
                {
                    None => CellFormula::None,
                    Some(f_node)
                        if !matches!(
                            f_node.attribute("t"),
                            None | Some("normal")
                        ) && !scalar_lookup(f_node, &cell_ref) =>
                    {
                        CellFormula::EmptyOrShared
                    }
                    Some(f_node) => f_node
                        .text()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map_or(CellFormula::EmptyOrShared, |expr| {
                            CellFormula::Inline(expr.to_owned())
                        }),
                };
                let has_cache = cached_value.is_some();
                let display_text = match cell_type.as_deref() {
                    Some("s") => cached_value
                        .as_deref()
                        .and_then(|idx| idx.parse::<usize>().ok())
                        .and_then(|idx| shared_strings.get(idx))
                        .cloned()
                        .ok_or_else(|| format!("{sheet_title}!{cell_ref}: invalid shared string index"))?,
                    Some("inlineStr") => rich_text(cell).into(),
                    _ => cached_value.unwrap_or_default().into(),
                };
                if row_num == 1 && !display_text.trim().is_empty() {
                    headers.insert(
                        (sheet_lower.clone(), col.clone()),
                        display_text.trim().to_owned(),
                    );
                }
                if cells.len() >= MAX_XLSX_CELLS {
                    return Err(format!(
                        "xlsx cell count exceeds maximum budget ({MAX_XLSX_CELLS})"
                    ));
                }
                if index
                    .insert(
                        (sheet_lower.clone(), cell_ref.clone()),
                        cells.len(),
                    )
                    .is_some()
                {
                    return Err(format!(
                        "duplicate cell {sheet_title}!{cell_ref}"
                    ));
                }
                cells.push(CellRecord {
                    row_index: row_idx,
                    sheet: sheet_title.clone(),
                    col,
                    row_num,
                    cell_ref,
                    cell_type,
                    style_idx,
                    has_cache,
                    formula,
                    display_text,
                });
            }
        }
    }

    Ok(SpreadsheetModel {
        date1904,
        date_style_indices,
        clock_styles,
        currency_by_style,
        sheets_order,
        cells,
        index,
        headers,
    })
}

fn has_english_date_word(header: &str) -> bool {
    let bytes = header.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            let prev = bytes[i - 1];
            let curr = bytes[i];
            let next_is_lower =
                bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase);
            let camel_boundary = curr.is_ascii_uppercase()
                && (prev.is_ascii_lowercase() || next_is_lower);
            if camel_boundary {
                break;
            }
            i += 1;
        }
        let token = &bytes[start..i];
        if token.eq_ignore_ascii_case(b"date")
            || token.eq_ignore_ascii_case(b"dates")
            || token.eq_ignore_ascii_case(b"datetime")
        {
            return true;
        }
    }
    false
}

fn is_date_header(header: &str) -> bool {
    const CN_DATE_CUES: &[&str] = &["日期", "截止", "有效期", "交付日", "签发"];
    const CN_DURATION_TIME_CUES: &[&str] = &[
        "耗时",
        "用时",
        "处理时间",
        "响应时间",
        "等待时间",
        "持续时间",
        "运行时间",
    ];

    if has_english_date_word(header)
        || CN_DATE_CUES.iter().any(|cue| header.contains(cue))
    {
        return true;
    }
    header.contains("时间")
        && !CN_DURATION_TIME_CUES.iter().any(|cue| header.contains(cue))
}

fn is_non_date_summary_or_placeholder(trimmed: &str) -> bool {
    const ALLOWED_LABELS: &[&str] = &[
        "total",
        "subtotal",
        "sub-total",
        "sub total",
        "grand total",
        "summary",
        "average",
        "avg",
        "tbd",
        "n/a",
        "na",
        "none",
        "-",
        "--",
        "---",
        "–",
        "—",
        "——",
        "合计",
        "总计",
        "小计",
        "汇总",
        "平均",
        "平均值",
        "待定",
        "无",
        "暂无",
    ];

    let normalized = trimmed.trim_end_matches([':', '：']).trim();
    !normalized.is_empty()
        && ALLOWED_LABELS
            .iter()
            .any(|label| normalized.eq_ignore_ascii_case(label))
}

fn looks_like_date_literal(raw: &str) -> bool {
    let s = raw.trim();
    if s.len() < 8 || s.len() > 24 {
        return false;
    }
    for sep in ['-', '/', '.'] {
        let parts: Vec<&str> = s.split(sep).collect();
        if let [y, m, d] = parts.as_slice()
            && y.len() == 4
            && y.bytes().all(|b| b.is_ascii_digit())
            && (1..=2).contains(&m.len())
            && (1..=2).contains(&d.len())
            && let (Ok(yv), Ok(mv), Ok(dv)) =
                (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>())
            && (1900..=2100).contains(&yv)
            && (1..=12).contains(&mv)
            && (1..=31).contains(&dv)
        {
            return true;
        }
    }
    if let Some((y, rest)) = s.split_once('年')
        && let Some((m, rest)) = rest.split_once('月')
        && let Some(d) = rest.strip_suffix('日')
        && let (Ok(yv), Ok(mv), Ok(dv)) = (
            y.trim().parse::<u32>(),
            m.trim().parse::<u32>(),
            d.trim().parse::<u32>(),
        )
        && (1900..=2100).contains(&yv)
        && (1..=12).contains(&mv)
        && (1..=31).contains(&dv)
    {
        return true;
    }
    false
}

/// Type-first calendar and date check on an `.xlsx` workbook:
/// catches `date1904="1"`, `t="s"` / string fake-dates, and 1900 leap-day `serial == 60`.
fn check_model_dates_and_calendar(model: &SpreadsheetModel) -> CheckOutcome {
    if model.date1904 {
        return CheckOutcome::Fail {
            code: "XLSX_DATE1904_CALENDAR".to_owned(),
            detail: "workbook enables date1904=\"1\" calendar system"
                .to_owned(),
        };
    }

    let mut ordered_cells: Vec<&CellRecord> = model.cells.iter().collect();
    ordered_cells.sort_by(|a, b| {
        (&a.sheet, a.row_num, &a.cell_ref).cmp(&(
            &b.sheet,
            b.row_num,
            &b.cell_ref,
        ))
    });

    for cell in ordered_cells {
        let sheet_lower = cell.sheet.to_ascii_lowercase();
        let in_date_col = cell.row_num > 1
            && model
                .headers
                .get(&(sheet_lower, cell.col.clone()))
                .is_some_and(|h| is_date_header(h));
        let has_date_style = cell
            .style_idx
            .is_some_and(|idx| model.date_style_indices.contains(&idx));
        let clock = cell.style_idx.and_then(|i| model.clock_styles.get(&i));
        let in_date_context = in_date_col || has_date_style || clock.is_some();
        let trimmed = cell.display_text.trim();

        match cell.cell_type.as_deref() {
            Some(t @ ("s" | "inlineStr" | "str")) => {
                if !trimmed.is_empty()
                    && (looks_like_date_literal(trimmed)
                        || (in_date_context
                            && !is_non_date_summary_or_placeholder(trimmed)))
                {
                    return CheckOutcome::Fail {
                        code: "XLSX_TEXT_FAKE_DATE".to_owned(),
                        detail: format!(
                            "{}!{}: text cell (t=\"{t}\") stores date-like text \"{trimmed}\"",
                            cell.sheet, cell.cell_ref
                        ),
                    };
                }
            }
            None | Some("n") => {
                if in_date_context
                    && cell.has_cache
                    && let Ok(serial) = cell.display_text.parse::<f64>()
                {
                    let raw_v = &cell.display_text;
                    if let Some(duration) = clock {
                        if !serial.is_finite()
                            || serial < 0.0
                            || (!duration && serial >= 1.0)
                        {
                            return CheckOutcome::Fail {
                                code: "XLSX_INVALID_TIME_SERIAL".into(),
                                detail: format!(
                                    "{}!{}: invalid time {raw_v}",
                                    cell.sheet, cell.cell_ref
                                ),
                            };
                        }
                        continue;
                    }
                    if serial.is_finite() && (60.0..61.0).contains(&serial) {
                        return CheckOutcome::Fail {
                            code: "XLSX_SERIAL_60_LEAP_BUG".to_owned(),
                            detail: format!(
                                "{}!{}: invalid 1900 leap-day Excel date serial {raw_v}",
                                cell.sheet, cell.cell_ref
                            ),
                        };
                    }
                    if has_date_style && (!serial.is_finite() || serial < 1.0) {
                        return CheckOutcome::Fail {
                            code: "XLSX_INVALID_DATE_SERIAL".to_owned(),
                            detail: format!(
                                "{}!{}: invalid Excel date serial {raw_v}",
                                cell.sheet, cell.cell_ref
                            ),
                        };
                    }
                }
            }
            _ => {}
        }
    }
    CheckOutcome::Pass
}

/// Runs L1 + L2 deterministic spreadsheet checks through the four-state engine.
#[must_use]
pub fn run_xlsx_four_state_checks(
    xlsx_path: &Path,
    bytes: &[u8],
) -> FourStateRun {
    check_parsed_workbook(xlsx_path, &parse_spreadsheet_model(bytes))
}

pub(super) fn check_parsed_workbook(
    xlsx_path: &Path,
    parsed_ref: &Result<SpreadsheetModel, String>,
) -> FourStateRun {
    let check = |name: &str, run: fn(&SpreadsheetModel) -> CheckOutcome| {
        DeterministicCheckStep {
            check_name: name.to_owned(),
            phase: PHASE_L2_DETERMINISTIC.to_owned(),
            depends_on: vec!["ooxml_archive_structure".to_owned()],
            execute: Box::new(move || match parsed_ref {
                Ok(model) => run(model),
                Err(detail) => CheckOutcome::Unknown {
                    reason: detail.clone(),
                },
            }),
        }
    };
    let steps = vec![
        DeterministicCheckStep {
            check_name: "ooxml_archive_structure".to_owned(),
            phase: PHASE_L1_STRUCTURE.to_owned(),
            depends_on: Vec::new(),
            execute: Box::new(move || match parsed_ref {
                Ok(_) => CheckOutcome::Pass,
                Err(detail) => CheckOutcome::Fail {
                    code: "XLSX_STRUCTURE".to_owned(),
                    detail: detail.clone(),
                },
            }),
        },
        check("xlsx_calendar_and_dates", check_model_dates_and_calendar),
        check("xlsx_formula_cache", check_model_formula_cache),
    ];
    run_four_state_pipeline(&[xlsx_path.to_path_buf()], None, steps)
}
