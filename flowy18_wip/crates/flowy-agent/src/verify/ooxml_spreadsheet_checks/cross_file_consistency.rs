//! 跨文件（.xlsx vs .pptx）金额与币种确定性比对，缺锚点显式标 Unknown 绝不猜通过。

use std::collections::HashMap;

use flowy_agent_store::{CheckOutcome, NamedCheckOutcome};

use serde::Deserialize;

use super::super::ooxml::preflight_pptx_archive;
use super::formula_cents_eval::{fixed_to_cents_i64, parse_fixed_scaled};
use super::{
    CellRecord, CurrencyCode, SpreadsheetModel, parse_spreadsheet_model,
};

pub(super) fn currency_from_text_or_format(raw: &str) -> Option<CurrencyCode> {
    let upper = raw.to_ascii_uppercase();
    if raw.contains('$') || upper.contains("USD") || raw.contains("美元") {
        Some(CurrencyCode::Usd)
    } else if raw.contains('€') || upper.contains("EUR") || raw.contains("欧元")
    {
        Some(CurrencyCode::Eur)
    } else if raw.contains('£') || upper.contains("GBP") || raw.contains("英镑")
    {
        Some(CurrencyCode::Gbp)
    } else if raw.contains('¥')
        || raw.contains('￥')
        || upper.contains("CNY")
        || upper.contains("RMB")
        || raw.contains("人民币")
        || (raw.contains('元')
            && !["日元", "韩元", "港元", "加元", "澳元", "新元"]
                .iter()
                .any(|other| raw.contains(other)))
    {
        Some(CurrencyCode::Cny)
    } else {
        None
    }
}

/// Anchor pair linking one `.xlsx` cell to one `.pptx` shape for cross-file
/// amount and currency consistency verification.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CrossFileAmountAnchor {
    pub label: String,
    pub xlsx_anchor: String,
    pub pptx_shape: String,
}

fn parse_monetary_cents(raw: &str) -> Option<(i64, Option<CurrencyCode>)> {
    let currency = currency_from_text_or_format(raw);
    let chars: Vec<(usize, char)> = raw.char_indices().collect();
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx].1;
        let starts_num = ch.is_ascii_digit()
            || (ch == '-'
                && chars
                    .get(idx + 1)
                    .is_some_and(|(_, next)| next.is_ascii_digit()));
        if !starts_num {
            idx += 1;
            continue;
        }
        let prev_char =
            idx.checked_sub(1).and_then(|i| chars.get(i)).map(|c| c.1);
        let start_byte = chars[idx].0;
        let mut end_idx = idx + 1;
        while end_idx < chars.len() {
            let cur = chars[end_idx].1;
            let internal_sep = matches!(cur, ',' | '.')
                && chars
                    .get(end_idx + 1)
                    .is_some_and(|(_, next)| next.is_ascii_digit());
            if cur.is_ascii_digit() || internal_sep {
                end_idx += 1;
            } else {
                break;
            }
        }
        let end_byte = chars.get(end_idx).map_or(raw.len(), |(p, _)| *p);
        let tail = raw[end_byte..].trim_start();
        // Skip calendar/quarter prefixes such as `2026年Q3`, `2026-04-01`, `Q3`, `4月`.
        let is_quarter_num = matches!(prev_char, Some('Q' | 'q' | 'H' | 'h'))
            && end_idx - idx == 1;
        let is_calendar_unit = tail.starts_with(['年', '月', '日', '季']);
        let is_iso_date_part = (tail.starts_with('-') || tail.starts_with('/'))
            && tail.chars().nth(1).is_some_and(|c| c.is_ascii_digit())
            && end_idx - idx == 4;
        if is_iso_date_part {
            let mut skip_idx = end_idx;
            while skip_idx < chars.len()
                && (chars[skip_idx].1.is_ascii_digit()
                    || matches!(chars[skip_idx].1, '-' | '/'))
            {
                skip_idx += 1;
            }
            idx = skip_idx;
            continue;
        }
        if is_quarter_num || is_calendar_unit {
            idx = end_idx;
            continue;
        }
        let num_str = raw[start_byte..end_byte].replace(',', "");
        let Some(base) = parse_fixed_scaled(&num_str) else {
            idx = end_idx;
            continue;
        };
        let multiplier: i128 = if tail.starts_with('万') {
            10_000
        } else if tail.starts_with('亿') {
            100_000_000
        } else {
            1
        };
        let cents = fixed_to_cents_i64(base.checked_mul(multiplier)?)?;
        return Some((cents, currency));
    }
    None
}

fn lookup_xlsx_cell<'a>(
    model: &'a SpreadsheetModel,
    anchor: &str,
) -> Option<&'a CellRecord> {
    if let Some((sheet_part, cell_part)) = anchor.split_once('!') {
        let sheet_lower =
            sheet_part.trim().trim_matches('\'').to_ascii_lowercase();
        let cell_ref = cell_part.trim().replace('$', "").to_ascii_uppercase();
        model.cells.get(&(sheet_lower, cell_ref))
    } else {
        let cell_ref = anchor.trim().replace('$', "").to_ascii_uppercase();
        let first_sheet = model.sheets_order.first()?.to_ascii_lowercase();
        model.cells.get(&(first_sheet, cell_ref))
    }
}

/// Cross-file `.xlsx` vs `.pptx` amount and currency consistency check.
///
/// Missing anchors or unparseable values are explicitly marked
/// [`CheckOutcome::Unknown`] — never guessed as [`CheckOutcome::Pass`].
#[must_use]
pub fn check_xlsx_pptx_amount_consistency(
    xlsx_bytes: &[u8],
    pptx_bytes: &[u8],
    anchors: &[CrossFileAmountAnchor],
) -> Vec<NamedCheckOutcome> {
    if anchors.is_empty() {
        return vec![NamedCheckOutcome {
            check_name: "cross_file_amount_consistency".to_owned(),
            outcome: CheckOutcome::Unknown {
                reason: "no cross-file amount anchors configured".to_owned(),
            },
        }];
    }
    let model = match parse_spreadsheet_model(xlsx_bytes) {
        Ok(m) => m,
        Err(detail) => {
            return vec![NamedCheckOutcome {
                check_name: "cross_file_amount_consistency".to_owned(),
                outcome: CheckOutcome::Fail {
                    code: "CROSS_FILE_XLSX_INVALID".to_owned(),
                    detail,
                },
            }];
        }
    };
    if let Err(detail) = preflight_pptx_archive(pptx_bytes) {
        return vec![NamedCheckOutcome {
            check_name: "cross_file_amount_consistency".to_owned(),
            outcome: CheckOutcome::Fail {
                code: "CROSS_FILE_PPTX_INVALID".to_owned(),
                detail,
            },
        }];
    }
    let presentation = match rpptx::Presentation::from_bytes(pptx_bytes) {
        Ok(p) => p,
        Err(err) => {
            return vec![NamedCheckOutcome {
                check_name: "cross_file_amount_consistency".to_owned(),
                outcome: CheckOutcome::Fail {
                    code: "CROSS_FILE_PPTX_INVALID".to_owned(),
                    detail: err.to_string(),
                },
            }];
        }
    };
    let mut pptx_shapes: HashMap<String, String> = HashMap::new();
    for slide in presentation.slides() {
        for shape in slide.shapes() {
            if let Some(name) = shape.non_visual_name() {
                pptx_shapes.insert(name, shape.text().unwrap_or_default());
            }
        }
    }

    anchors
        .iter()
        .map(|anchor| {
            let check_name = format!("cross_file:{}", anchor.label);
            let Some(cell) = lookup_xlsx_cell(&model, &anchor.xlsx_anchor)
            else {
                return NamedCheckOutcome {
                    check_name,
                    outcome: CheckOutcome::Unknown {
                        reason: format!(
                            "xlsx anchor `{}` missing",
                            anchor.xlsx_anchor
                        ),
                    },
                };
            };
            let Some(shape_text) = pptx_shapes.get(&anchor.pptx_shape) else {
                return NamedCheckOutcome {
                    check_name,
                    outcome: CheckOutcome::Unknown {
                        reason: format!(
                            "pptx shape anchor `{}` missing",
                            anchor.pptx_shape
                        ),
                    },
                };
            };
            let Some((xlsx_cents, xlsx_text_curr)) =
                parse_monetary_cents(&cell.display_text)
            else {
                return NamedCheckOutcome {
                    check_name,
                    outcome: CheckOutcome::Unknown {
                        reason: format!(
                            "xlsx anchor `{}` has no parseable monetary amount",
                            anchor.xlsx_anchor
                        ),
                    },
                };
            };
            let xlsx_curr = xlsx_text_curr.or_else(|| {
                cell.style_idx
                    .and_then(|idx| model.currency_by_style.get(&idx).copied())
            });
            let Some((pptx_cents, pptx_curr)) =
                parse_monetary_cents(shape_text)
            else {
                return NamedCheckOutcome {
                    check_name,
                    outcome: CheckOutcome::Unknown {
                        reason: format!(
                            "pptx shape `{}` has no parseable monetary amount",
                            anchor.pptx_shape
                        ),
                    },
                };
            };
            if let (Some(xc), Some(pc)) = (xlsx_curr, pptx_curr)
                && xc != pc
            {
                return NamedCheckOutcome {
                    check_name,
                    outcome: CheckOutcome::Fail {
                        code: "CROSS_FILE_CURRENCY_MISMATCH".to_owned(),
                        detail: format!(
                            "{}: xlsx currency {xc:?} != pptx currency {pc:?}",
                            anchor.label
                        ),
                    },
                };
            }
            if xlsx_cents != pptx_cents {
                return NamedCheckOutcome {
                    check_name,
                    outcome: CheckOutcome::Fail {
                        code: "CROSS_FILE_AMOUNT_MISMATCH".to_owned(),
                        detail: format!(
                            "{}: xlsx {} cents != pptx {} cents",
                            anchor.label, xlsx_cents, pptx_cents
                        ),
                    },
                };
            }
            NamedCheckOutcome {
                check_name,
                outcome: CheckOutcome::Pass,
            }
        })
        .collect()
}
