//! OOXML 电子表格确定性断言：类型优先日期检查、历法边界、整数分公式守恒与跨文件金额比对。

mod cross_file_consistency;
mod formula_cents_eval;
mod formula_expr_parser;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Cursor;
use std::path::Path;

use flowy_agent_store::CheckOutcome;

use self::cross_file_consistency::currency_from_text_or_format;
pub use self::cross_file_consistency::{
    CrossFileAmountAnchor, check_xlsx_pptx_amount_consistency,
};
use self::formula_cents_eval::check_model_formula_cache;
pub use self::formula_cents_eval::{
    FormulaCellInput, FormulaCellKind, FormulaSheetInput,
    evaluate_formula_cells, format_excel_number,
};
use super::four_state_engine::{
    DeterministicCheckStep, FourStateRun, PHASE_L1_STRUCTURE,
    PHASE_L2_DETERMINISTIC, run_four_state_pipeline,
};
use super::ooxml::{
    MAX_ARCHIVE_XML_BYTES, MAX_PPTX_ENTRIES, MAX_XLSX_CELLS,
    read_zip_xml_budgeted, resolve_xlsx_sheets,
};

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
struct CellRecord {
    sheet: String,
    col: String,
    row_num: u32,
    cell_ref: String,
    cell_type: Option<String>,
    style_idx: Option<usize>,
    cached_value: Option<String>,
    formula: CellFormula,
    display_text: String,
}

#[derive(Debug)]
struct SpreadsheetModel {
    date1904: bool,
    date_style_indices: BTreeSet<usize>,
    currency_by_style: BTreeMap<usize, CurrencyCode>,
    sheets_order: Vec<String>,
    /// Keyed by `(sheet_name_lower, cell_ref_upper)`.
    cells: HashMap<(String, String), CellRecord>,
    /// Per-sheet header labels keyed by `(sheet_name_lower, col_upper)`.
    headers: HashMap<(String, String), String>,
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

fn parse_styles(
    styles_xml: Option<&str>,
) -> Result<(BTreeSet<usize>, BTreeMap<usize, CurrencyCode>), String> {
    let mut date_styles = BTreeSet::new();
    let mut currencies = BTreeMap::new();
    let Some(xml) = styles_xml else {
        return Ok((date_styles, currencies));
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
            if let Some(fmt_id) =
                xf.attribute("numFmtId").and_then(|s| s.parse::<u32>().ok())
            {
                let custom = custom_fmts.get(&fmt_id).map(String::as_str);
                if is_builtin_date_num_fmt(fmt_id)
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
    Ok((date_styles, currencies))
}

/// Check every generated cache, then sample a bounded set of data coordinates.
/// Row labels can repeat or be blank, so only cell addresses are unambiguous.
pub fn generated_xlsx_anchors(
    bytes: &[u8],
    expected: &HashMap<(String, String), f64>,
    limit: usize,
) -> Result<Vec<super::DeckAnchor>, String> {
    let model = parse_spreadsheet_model(bytes)?;
    for ((sheet, address), value) in expected {
        let cell = model
            .cells
            .get(&(sheet.to_ascii_lowercase(), address.clone()));
        if !cell.is_some_and(|c| {
            matches!(c.formula, CellFormula::Inline(_))
                && c.display_text == format_excel_number(*value)
        }) {
            return Err(format!(
                "{sheet}!{address}: formula cache missing or incorrect"
            ));
        }
    }

    let mut cells: Vec<_> = model
        .cells
        .into_values()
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

fn parse_spreadsheet_model(bytes: &[u8]) -> Result<SpreadsheetModel, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| format!("invalid xlsx zip archive: {err}"))?;
    if archive.len() > MAX_PPTX_ENTRIES {
        return Err(format!(
            "xlsx archive exceeds maximum entry count ({MAX_PPTX_ENTRIES})"
        ));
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
    let (date_style_indices, currency_by_style) =
        parse_styles(styles_xml.as_deref())?;

    let shared_strings: Vec<String> = match read_optional_zip_xml_strict(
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
                .map(|si| {
                    si.descendants()
                        .filter(|n| {
                            n.is_element() && n.tag_name().name() == "t"
                        })
                        .filter_map(|n| n.text())
                        .collect::<String>()
                })
                .collect()
        }
    };

    let resolved_sheets =
        resolve_xlsx_sheets(&mut archive, &wb_doc, &mut xml_budget);
    if resolved_sheets.is_empty() {
        return Err("xlsx workbook contains no worksheets".to_owned());
    }

    let mut sheets_order = Vec::with_capacity(resolved_sheets.len());
    let mut cells = HashMap::new();
    let mut headers = HashMap::new();

    for (sheet_title, sheet_path) in resolved_sheets {
        let sheet_xml =
            read_zip_xml_budgeted(&mut archive, &sheet_path, &mut xml_budget)
                .ok_or_else(|| format!("unreadable worksheet {sheet_path}"))?;
        let doc = roxmltree::Document::parse(&sheet_xml).map_err(|err| {
            format!("malformed worksheet {sheet_path}: {err}")
        })?;
        let sheet_lower = sheet_title.to_ascii_lowercase();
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
            for (col_idx, cell) in row
                .children()
                .filter(|n| n.is_element() && n.tag_name().name() == "c")
                .enumerate()
            {
                let cell_ref = cell.attribute("r").map_or_else(
                    || {
                        format!(
                            "{}{}",
                            super::ooxml::column_letters(col_idx),
                            row_num
                        )
                    },
                    str::to_ascii_uppercase,
                );
                let col: String = cell_ref
                    .chars()
                    .take_while(char::is_ascii_alphabetic)
                    .collect();
                let cell_type = cell.attribute("t").map(str::to_owned);
                let style_idx =
                    cell.attribute("s").and_then(|s| s.parse::<usize>().ok());
                let cached_value = cell
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "v")
                    .and_then(|n| n.text())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let formula = match cell
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "f")
                {
                    None => CellFormula::None,
                    Some(f_node) => f_node
                        .text()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map_or(CellFormula::EmptyOrShared, |expr| {
                            CellFormula::Inline(expr.to_owned())
                        }),
                };
                let display_text = match cell_type.as_deref() {
                    Some("s") => cached_value
                        .as_deref()
                        .and_then(|idx| idx.parse::<usize>().ok())
                        .and_then(|idx| shared_strings.get(idx))
                        .cloned()
                        .unwrap_or_default(),
                    Some("inlineStr") => cell
                        .descendants()
                        .filter(|n| {
                            n.is_element() && n.tag_name().name() == "t"
                        })
                        .filter_map(|n| n.text())
                        .collect::<String>(),
                    _ => cached_value.clone().unwrap_or_default(),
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
                cells.insert(
                    (sheet_lower.clone(), cell_ref.clone()),
                    CellRecord {
                        sheet: sheet_title.clone(),
                        col,
                        row_num,
                        cell_ref,
                        cell_type,
                        style_idx,
                        cached_value,
                        formula,
                        display_text,
                    },
                );
            }
        }
    }

    Ok(SpreadsheetModel {
        date1904,
        date_style_indices,
        currency_by_style,
        sheets_order,
        cells,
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

    let mut ordered_cells: Vec<&CellRecord> = model.cells.values().collect();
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
        let in_date_context = in_date_col || has_date_style;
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
                    && let Some(raw_v) = cell.cached_value.as_deref()
                    && let Ok(serial) = raw_v.parse::<f64>()
                {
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
    let parsed = parse_spreadsheet_model(bytes);
    let parsed_ref = &parsed;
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
        DeterministicCheckStep {
            check_name: "xlsx_calendar_and_dates".to_owned(),
            phase: PHASE_L2_DETERMINISTIC.to_owned(),
            depends_on: vec!["ooxml_archive_structure".to_owned()],
            execute: Box::new(move || match parsed_ref {
                Ok(model) => check_model_dates_and_calendar(model),
                Err(detail) => CheckOutcome::Unknown {
                    reason: detail.clone(),
                },
            }),
        },
        DeterministicCheckStep {
            check_name: "xlsx_formula_cache".to_owned(),
            phase: PHASE_L2_DETERMINISTIC.to_owned(),
            depends_on: vec!["ooxml_archive_structure".to_owned()],
            execute: Box::new(move || match parsed_ref {
                Ok(model) => check_model_formula_cache(model),
                Err(detail) => CheckOutcome::Unknown {
                    reason: detail.clone(),
                },
            }),
        },
    ];
    run_four_state_pipeline(&[xlsx_path.to_path_buf()], None, steps)
}
