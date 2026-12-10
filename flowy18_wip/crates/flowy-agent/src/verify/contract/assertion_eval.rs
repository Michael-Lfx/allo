//! Pinned-fact extraction (quotes/dates) and deterministic contract assertion evaluation.

use std::collections::BTreeMap;
use std::path::Path;

#[cfg(test)]
use flowy_agent_core::{TrackedObject, TrackedObjectKind};

use super::super::ooxml::push_unique;
use super::super::{VALUE_MISMATCH, VerifyIssue};
use super::BriefContract;

impl BriefContract {
    pub(in crate::verify) fn check_pinned_facts_for_path(
        &self,
        artifact_path: &Path,
        observed_text: &str,
        issues: &mut Vec<VerifyIssue>,
    ) {
        let facts = self
            .to_work_contract()
            .confirmed_facts_for_artifact(artifact_path);
        self.check_facts_map(&facts, observed_text, issues);
    }

    #[cfg(test)]
    pub(in crate::verify) fn check_pinned_facts(
        &self,
        observed_text: &str,
        issues: &mut Vec<VerifyIssue>,
    ) {
        let wc = self.to_work_contract();
        let observed_lower = observed_text.to_ascii_lowercase();
        let matched_obj = wc
            .objects
            .iter()
            .find(|obj| {
                obj.kind == TrackedObjectKind::Deliverable
                    && obj.filename.as_deref().is_some_and(|name| {
                        let stem = name
                            .rsplit_once('.')
                            .map_or(name, |(s, _)| s)
                            .to_ascii_lowercase();
                        stem.chars().count() >= 3
                            && observed_lower.contains(&stem)
                    })
            })
            .or_else(|| {
                if observed_text.contains("报价表") {
                    let sheets: Vec<&TrackedObject> = wc
                        .objects
                        .iter()
                        .filter(|obj| {
                            obj.kind == TrackedObjectKind::Deliverable
                                && obj.extension.eq_ignore_ascii_case("xlsx")
                        })
                        .collect();
                    (sheets.len() == 1).then_some(sheets[0])
                } else {
                    None
                }
            });
        let facts = match matched_obj {
            Some(obj) => wc.confirmed_facts_for(&obj.object_id),
            None => self.pinned_facts.clone(),
        };
        self.check_facts_map(&facts, observed_text, issues);
    }

    fn check_facts_map(
        &self,
        facts: &BTreeMap<String, String>,
        observed_text: &str,
        issues: &mut Vec<VerifyIssue>,
    ) {
        if facts.is_empty() {
            return;
        }
        let normalized_doc = compact_text(observed_text);
        let single_deliverable = self.required_items.len() <= 1;
        if let Some(expected_quote) = facts.get("quote") {
            let mentions_price = [
                "报价", "总价", "预算", "万", "元", "¥", "$", "price", "quote",
            ]
            .iter()
            .any(|token| normalized_doc.contains(token));
            if (single_deliverable || mentions_price)
                && !quote_matches(&normalized_doc, expected_quote)
            {
                push_unique(issues, VALUE_MISMATCH, "brief_quote");
            }
        }
        if let Some(expected_date) = facts.get("date") {
            let mentions_date = ["日期", "202", "年", "月", "date"]
                .iter()
                .any(|token| normalized_doc.contains(token));
            if (single_deliverable || mentions_date)
                && !date_matches(&normalized_doc, expected_date)
            {
                push_unique(issues, VALUE_MISMATCH, "brief_date");
            }
        }
    }
}

pub(in crate::verify) fn extract_pinned_facts(
    brief: &str,
) -> BTreeMap<String, String> {
    let mut facts = BTreeMap::new();
    if let Some(quote) = extract_quote_fact(brief) {
        facts.insert("quote".to_owned(), quote);
    }
    if let Some(date) = extract_date_fact(brief) {
        facts.insert("date".to_owned(), date);
    }
    facts
}

fn split_quote_clause(after: &str) -> &str {
    for (idx, ch) in after.char_indices() {
        if matches!(ch, '，' | '。' | ';' | '；' | '\n') {
            return &after[..idx];
        }
        if ch == ',' {
            let next_is_digit = after[idx + 1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit());
            if !next_is_digit {
                return &after[..idx];
            }
        }
    }
    after
}

pub(in crate::verify) fn extract_quote_fact(brief: &str) -> Option<String> {
    let lower = brief.to_ascii_lowercase();
    let mut all_matches: Vec<(usize, String)> = Vec::new();
    for keyword in ["报价", "总价", "预算", "quote", "price"] {
        for (pos, _) in lower.match_indices(keyword) {
            let after = &brief[pos + keyword.len()..];
            // Skip document nouns such as "报价表" / "报价单".
            if after.starts_with('表') || after.starts_with('单') {
                continue;
            }
            let clause = split_quote_clause(after);
            let window: String = clause.chars().take(48).collect();
            let chars: Vec<(usize, char)> = window.char_indices().collect();
            let mut found: Vec<(usize, usize, String)> = Vec::new();
            let mut idx = 0_usize;
            while idx < chars.len() {
                if !chars[idx].1.is_ascii_digit() {
                    idx += 1;
                    continue;
                }
                let start_idx = idx;
                let mut end_idx = start_idx;
                while end_idx < chars.len() {
                    let ch = chars[end_idx].1;
                    let is_internal_sep = matches!(ch, '.' | ',')
                        && chars
                            .get(end_idx + 1)
                            .is_some_and(|(_, next)| next.is_ascii_digit());
                    if ch.is_ascii_digit() || is_internal_sep {
                        end_idx += 1;
                    } else {
                        break;
                    }
                }
                let start_byte = chars[start_idx].0;
                let end_byte =
                    chars.get(end_idx).map_or(window.len(), |(p, _)| *p);
                let number = window[start_byte..end_byte]
                    .replace(',', "")
                    .trim_end_matches('.')
                    .to_owned();
                let tail = window[end_byte..].trim_start();
                let tail_lower = tail.to_ascii_lowercase();
                let is_non_currency_unit = tail
                    .chars()
                    .next()
                    .is_some_and(|c| "页张年月日期%倍人个天".contains(c))
                    || tail.starts_with("小时")
                    || [
                        "slide", "option", "item", "page", "file", "day",
                        "month", "year", "version", "part", "sheet", "row",
                        "col",
                    ]
                    .iter()
                    .any(|word| tail_lower.starts_with(word))
                    || (tail.starts_with('-')
                        && tail[1..]
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit()));
                if !number.is_empty() && !is_non_currency_unit {
                    let unit = if tail.starts_with("万元")
                        || tail.starts_with('万')
                    {
                        "万"
                    } else if tail.starts_with("亿元") || tail.starts_with('亿')
                    {
                        "亿"
                    } else if tail.starts_with('元') {
                        "元"
                    } else {
                        ""
                    };
                    found.push((start_idx, end_idx, format!("{number}{unit}")));
                }
                idx = end_idx;
            }
            let Some((first_start, _, _)) = found.first() else {
                continue;
            };
            let prefix_raw: String =
                chars[..*first_start].iter().map(|(_, c)| *c).collect();
            let prefix_cleaned = prefix_raw
                .to_ascii_lowercase()
                .replace("rmb", "")
                .replace("cny", "")
                .replace("usd", "")
                .replace(" of ", " ")
                .replace(" is ", " ")
                .replace(" at ", " ")
                .replace(" to ", " ")
                .replace("控制在", "")
                .replace("大约", "")
                .replace("约为", "");
            let prefix_ok = prefix_cleaned.chars().all(|c| {
                c.is_whitespace()
                    || ":：=为是约共改成调整变更更新至到从由¥￥$(（to"
                        .contains(c)
            });
            if !prefix_ok {
                continue;
            }
            let mut chosen = 0_usize;
            for next_i in 1..found.len() {
                let prev_end = found[chosen].1;
                let next_start = found[next_i].0;
                let between: String = chars[prev_end..next_start]
                    .iter()
                    .map(|(_, c)| *c)
                    .collect();
                let between_lower = between.to_ascii_lowercase();
                let is_replacement =
                    ["改", "调", "变", "至", "到", "成", "->", "→", " to "]
                        .iter()
                        .any(|cue| between_lower.contains(cue))
                        && !between.contains("有效")
                        && !between.contains("截止");
                if is_replacement {
                    chosen = next_i;
                }
            }
            all_matches.push((pos, found[chosen].2.clone()));
        }
    }
    all_matches.sort_by_key(|(pos, _)| *pos);
    if all_matches.len() >= 2 {
        let has_update_or_contrast = [
            "改", "调", "变", "更新", "今年", "最新", "现在", "->", "→", " to ",
        ]
        .iter()
        .any(|cue| lower.contains(cue));
        if has_update_or_contrast {
            return all_matches.last().map(|(_, q)| q.clone());
        }
    }
    all_matches.first().map(|(_, q)| q.clone())
}

pub(in crate::verify) fn extract_date_fact(brief: &str) -> Option<String> {
    let mut matches: Vec<(usize, String)> = Vec::new();
    let bytes = brief.as_bytes();
    // 1. YYYY-MM-DD or YYYY/MM/DD
    for i in 0..bytes.len().saturating_sub(7) {
        if bytes[i..].starts_with(b"20")
            && bytes.get(i + 2).is_some_and(u8::is_ascii_digit)
            && bytes.get(i + 3).is_some_and(u8::is_ascii_digit)
            && let Some(sep @ (b'-' | b'/')) = bytes.get(i + 4).copied()
        {
            let rest = &brief[i + 5..];
            let mut parts = rest.split(char::from(sep));
            if let (Some(m_str), Some(d_tail)) = (parts.next(), parts.next()) {
                let d_digits: String =
                    d_tail.chars().take_while(char::is_ascii_digit).collect();
                if let (Ok(m), Ok(d)) =
                    (m_str.parse::<u32>(), d_digits.parse::<u32>())
                    && (1..=12).contains(&m)
                    && (1..=31).contains(&d)
                {
                    let year = &brief[i..i + 4];
                    matches.push((i, format!("{year}-{m:02}-{d:02}")));
                }
            }
        }
    }
    // 2. YYYY年M月D日 (allowing optional CJK spacing such as "2026 年 11 月 27 日")
    let chars: Vec<(usize, char)> = brief.char_indices().collect();
    for i in 0..chars.len() {
        if chars[i].1 == '年' {
            let mut y_end = i;
            while y_end > 0 && chars[y_end - 1].1.is_whitespace() {
                y_end -= 1;
            }
            if y_end < 4 {
                continue;
            }
            let y_start = y_end - 4;
            if y_start > 0 && chars[y_start - 1].1.is_ascii_digit() {
                continue;
            }
            let y: String =
                chars[y_start..y_end].iter().map(|(_, c)| *c).collect();
            if y.starts_with("20") && y.chars().all(|c| c.is_ascii_digit()) {
                let after_y = &brief[chars[i].0 + '年'.len_utf8()..];
                if let Some((m_str, after_m)) = after_y.split_once('月') {
                    let d_digits: String = after_m
                        .trim_start()
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect();
                    if let (Ok(m), Ok(d)) =
                        (m_str.trim().parse::<u32>(), d_digits.parse::<u32>())
                        && (1..=12).contains(&m)
                        && (1..=31).contains(&d)
                    {
                        matches.push((
                            chars[y_start].0,
                            format!("{y}-{m:02}-{d:02}"),
                        ));
                    }
                }
            }
        }
    }
    matches.sort_by_key(|(pos, _)| *pos);
    if matches.len() >= 2 {
        let lower = brief.to_ascii_lowercase();
        let has_change_verb =
            ["改", "调", "变", "换", "更新", "->", "→", " to "]
                .iter()
                .any(|marker| lower.contains(marker));
        if has_change_verb {
            return matches.last().map(|(_, date)| date.clone());
        }
        let is_range = ["以来", "至今", "到", "至", "~"]
            .iter()
            .any(|marker| brief.contains(marker));
        if is_range {
            return None;
        }
    }
    matches.first().map(|(_, date)| date.clone())
}

pub(in crate::verify) fn compact_text(input: &str) -> String {
    input
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != ',')
        .flat_map(char::to_lowercase)
        .collect()
}

fn contains_with_numeric_boundary(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let needle_starts_digit =
        needle.chars().next().is_some_and(|c| c.is_ascii_digit());
    let needle_ends_digit = needle
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_digit());
    for (pos, _) in haystack.match_indices(needle) {
        let before_ok = if needle_starts_digit {
            haystack[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_ascii_digit() || c == '.'))
        } else {
            true
        };
        let after_ok = if needle_ends_digit {
            let after_slice = &haystack[pos + needle.len()..];
            match after_slice.chars().next() {
                Some(c) if c.is_ascii_digit() => false,
                Some('.') => {
                    let after_dot = &after_slice[1..];
                    let frac: String = after_dot
                        .chars()
                        .take_while(char::is_ascii_digit)
                        .collect();
                    frac.is_empty() || frac.chars().all(|d| d == '0')
                }
                None | Some(_) => true,
            }
        } else {
            true
        };
        if before_ok && after_ok {
            return true;
        }
    }
    false
}

pub(in crate::verify) fn quote_matches(
    normalized_doc: &str,
    expected_quote: &str,
) -> bool {
    let target = compact_text(expected_quote);
    if contains_with_numeric_boundary(normalized_doc, &target) {
        return true;
    }
    if let Some(bare) = target.strip_suffix('元') {
        if contains_with_numeric_boundary(normalized_doc, bare) {
            return true;
        }
        if let Ok(val) = bare.parse::<f64>()
            && val >= 10_000.0
        {
            let wan = val / 10_000.0;
            let wan_str = if (wan - wan.round()).abs() < 1e-6 {
                format!("{}万", wan.round() as u64)
            } else {
                format!("{wan:.2}万")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            };
            if contains_with_numeric_boundary(normalized_doc, &wan_str) {
                return true;
            }
        }
    }
    if let Some(wan) = target.strip_suffix('万')
        && let Ok(val) = wan.parse::<f64>()
    {
        let expanded = format!("{}", (val * 10_000.0).round() as u64);
        if contains_with_numeric_boundary(normalized_doc, &expanded) {
            return true;
        }
    }
    if let Some(yi) = target.strip_suffix('亿')
        && let Ok(val) = yi.parse::<f64>()
    {
        let expanded = format!("{}", (val * 100_000_000.0).round() as u64);
        if contains_with_numeric_boundary(normalized_doc, &expanded) {
            return true;
        }
    }
    false
}

pub(in crate::verify) fn date_matches(
    normalized_doc: &str,
    expected_date: &str,
) -> bool {
    let target = compact_text(expected_date);
    if contains_with_numeric_boundary(normalized_doc, &target) {
        return true;
    }
    let parts: Vec<&str> = expected_date.split('-').collect();
    if let [y, m, d] = parts.as_slice()
        && let (Ok(m_num), Ok(d_num)) = (m.parse::<u32>(), d.parse::<u32>())
    {
        const EN_MONTHS: [(&str, &str); 12] = [
            ("january", "jan"),
            ("february", "feb"),
            ("march", "mar"),
            ("april", "apr"),
            ("may", "may"),
            ("june", "jun"),
            ("july", "jul"),
            ("august", "aug"),
            ("september", "sep"),
            ("october", "oct"),
            ("november", "nov"),
            ("december", "dec"),
        ];
        let mut variants = vec![
            format!("{y}/{m}/{d}"),
            format!("{y}/{m_num}/{d_num}"),
            format!("{y}-{m_num}-{d_num}"),
            format!("{y}.{m}.{d}"),
            format!("{y}.{m_num}.{d_num}"),
            format!("{y}年{m_num}月{d_num}日"),
            format!("{y}年{m}月{d}日"),
        ];
        if let Some((full, short)) =
            m_num.checked_sub(1).and_then(|i| EN_MONTHS.get(i as usize))
        {
            variants.push(format!("{full}{d_num}{y}"));
            variants.push(format!("{short}{d_num}{y}"));
            variants.push(format!("{short}.{d_num}{y}"));
            variants.push(format!("{d_num}{full}{y}"));
            variants.push(format!("{d_num}{short}{y}"));
        }
        return variants.iter().any(|variant| {
            contains_with_numeric_boundary(normalized_doc, variant)
        });
    }
    false
}
