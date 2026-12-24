//! Brief deliverable schema rules: explicit filenames, input/output cues, and required items.

use std::path::Path;

use flowy_agent_core::RequiredDeliverable;

use super::contains_deck_role_word;

const INPUT_MARKERS: &str = "根据|基于|参考|读取并整理|分析并整理|读取|只读|来源文件|源文件|不要修改|不要改动|禁止修改|勿改|阅读|查看|打开|上传了|上传|附件|已有|按照|按|依据|从|由|原有|原|read-only|read only|do not modify|don't modify|source file|based on|using|from|read|open|analyze|analyse|inspect|uploaded";

/// Verbs that indicate an input source only when no output verb precedes them
/// in the same clause (so noun-phrase deliverables like `生成一份财务分析 report.xlsx`
/// are never dropped while `分析 raw.csv` still classifies `raw.csv` as input).
const WEAK_INPUT_VERBS: &str = "分析|解析|检查";

const OUTPUT_MARKERS: &str = "生成|输出|制作|整理|保存为|导出为|写入|保存|创建|命名为|改名为|重命名为|更名为|改为|改成|交付|做|写|叫|create|build|make|generate|deliver|publish|save as|write|rename to|to|output";

const PHRASING_PREFIXES: &str = "请帮我做一份|帮我做一份|帮我写一份|帮我生成一份|请做一份|另做一份|再做一份|另写一份|再写一份|另生成一份|做一份|写一份|生成一份|制作一份|输出一份|请帮我|请帮|另做|再做|先保留|保留|仅把|只把|同步把|保存为|导出为|命名为|改名为|重命名为|更名为|改为|改成|生成|制作|输出|交付|打开|读取|上传了|上传|一份|一个|仅|只|叫|把|将|做|写";

fn rfind_marker(haystack: &str, marker: &str) -> Option<usize> {
    let starts_ascii = marker
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    let ends_ascii = marker
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric());
    if !starts_ascii && !ends_ascii {
        return haystack.rfind(marker);
    }
    for (pos, _) in haystack.rmatch_indices(marker) {
        let before_ok = !starts_ascii
            || haystack[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after_ok = !ends_ascii
            || haystack[pos + marker.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return Some(pos);
        }
    }
    None
}

fn marker_positions(prefix: &str) -> (Option<usize>, Option<usize>) {
    let lower = prefix.to_ascii_lowercase();
    let last_input = INPUT_MARKERS
        .split('|')
        .filter_map(|marker| {
            rfind_marker(&lower, marker).map(|pos| pos + marker.len())
        })
        .max();
    let last_output = OUTPUT_MARKERS
        .split('|')
        .filter_map(|marker| {
            rfind_marker(&lower, marker).map(|pos| pos + marker.len())
        })
        .max();
    (last_input, last_output)
}

fn is_input_source_context(prefix: &str) -> bool {
    let (last_input, last_output) = marker_positions(prefix);
    if let Some(in_end) = last_input {
        return last_output.is_none_or(|out_end| in_end >= out_end);
    }
    if last_output.is_none() {
        let lower = prefix.to_ascii_lowercase();
        return WEAK_INPUT_VERBS
            .split('|')
            .any(|marker| rfind_marker(&lower, marker).is_some());
    }
    false
}

fn is_readonly_input_suffix(after_clause: &str) -> bool {
    let trimmed = after_clause
        .trim_start()
        .trim_start_matches(['`', '"', '\'', '”', '’']);
    let lower = trimmed.to_ascii_lowercase();
    let cues = [
        "只读",
        "不要修改",
        "不要改动",
        "禁止修改",
        "勿改",
        "来源文件",
        "源文件",
        "read-only",
        "read only",
        "do not modify",
        "don't modify",
        "source file",
        "input file",
    ];
    if let Some(rest) = lower
        .strip_prefix('(')
        .or_else(|| lower.strip_prefix('（'))
        .or_else(|| lower.strip_prefix('['))
        .or_else(|| lower.strip_prefix('【'))
    {
        let close = rest.find([')', '）', ']', '】']).unwrap_or(rest.len());
        let inside = &rest[..close];
        if cues.iter().any(|cue| inside.contains(cue)) {
            return true;
        }
    }
    let head: String = lower.chars().take(18).collect();
    [
        "为来源文件",
        "是来源文件",
        "作为来源",
        "为源文件",
        "只读",
        "不要修改",
        "不要改动",
        "禁止修改",
        "勿改",
    ]
    .iter()
    .any(|prefix| head.starts_with(prefix))
}

fn clause_requests_output(prefix: &str) -> bool {
    marker_positions(prefix).1.is_some()
}

fn is_filename_boundary_char(ch: char) -> bool {
    ch.is_whitespace()
        || "，。；：！？（）【】《》“”‘’、,;:!?()[]{}<>\"'`/\\|".contains(ch)
}

fn strip_chinese_filename_prefix(stem: &str) -> &str {
    // Strip leading Chinese phrasing verbs/classifiers and embedded clause
    // quantifiers (e.g. "请帮青禾项目做一份报价表和三页青禾项目报价汇报" ->
    // "青禾项目报价汇报", "另做一份三页的青禾项目内部讨论稿" ->
    // "青禾项目内部讨论稿", "保留青禾项目报价汇报" -> "青禾项目报价汇报").
    let mut cur = stem;
    let chars: Vec<(usize, char)> = cur.char_indices().collect();
    let mut last_quantifier_end: Option<usize> = None;
    for idx in 1..chars.len() {
        let (byte_pos, ch) = chars[idx];
        let prev = chars[idx - 1].1;
        let is_unit = matches!(ch, '页' | '张' | '份')
            && (prev.is_ascii_digit() || is_cn_numeral_char(prev));
        if is_unit {
            let mut end = byte_pos + ch.len_utf8();
            if cur[end..].starts_with('的') {
                end += '的'.len_utf8();
            }
            if end < cur.len() {
                last_quantifier_end = Some(end);
            }
        }
    }
    if let Some(end) = last_quantifier_end {
        cur = &cur[end..];
    }
    loop {
        let mut stripped = false;
        for prefix in PHRASING_PREFIXES.split('|') {
            if let Some(rest) = cur.strip_prefix(prefix)
                && !rest.is_empty()
            {
                cur = rest;
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    cur.trim_start_matches(['的', '为', '叫', '是'])
}

pub fn parse_deliverable_specs(specs: &[String]) -> Vec<RequiredDeliverable> {
    let mut out: Vec<RequiredDeliverable> = Vec::new();
    for raw in specs {
        let trimmed =
            raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if trimmed.is_empty()
            || flowy_agent_core::is_scratch_deliverable_name(trimmed, "")
        {
            continue;
        }
        let item = if let Some(bare_ext) = trimmed.strip_prefix('.') {
            let ext = bare_ext.trim().to_ascii_lowercase();
            if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric())
            {
                continue;
            }
            RequiredDeliverable {
                filename: None,
                extension: ext,
            }
        } else if let Some(ext) = Path::new(trimmed)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|e| !e.is_empty())
        {
            let name = Path::new(trimmed)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(trimmed)
                .to_owned();
            RequiredDeliverable {
                filename: Some(name),
                extension: ext,
            }
        } else {
            let lower = trimmed.to_ascii_lowercase();
            let normalized = match lower.as_str() {
                "markdown" => "md",
                other if other.chars().all(|c| c.is_ascii_alphanumeric()) => {
                    other
                }
                _ => continue,
            };
            RequiredDeliverable {
                filename: None,
                extension: normalized.to_owned(),
            }
        };
        let dup = out.iter().any(|existing| {
            existing.extension.eq_ignore_ascii_case(&item.extension)
                && match (&existing.filename, &item.filename) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    (None, None) => true,
                    _ => false,
                }
        });
        if !dup {
            out.push(item);
        }
    }
    out
}

/// Sentence that names the only file the worker may create.
///
/// When that sentence contains a filename, every other filename in the brief
/// is a mention, not a deliverable.
fn exclusive_write_span(brief: &str) -> Option<(usize, usize)> {
    const MARKERS: &[&str] = &[
        "唯一允许的写入",
        "唯一允许写入",
        "唯一可以写入",
        "只允许写入",
        "只允许创建",
        "only file you may write",
        "only file you may create",
        "only allowed write",
        "only write",
    ];
    let lower = brief.to_ascii_lowercase();
    let (pos, marker_len) = MARKERS
        .iter()
        .filter_map(|marker| {
            let needle = marker.to_ascii_lowercase();
            lower.find(&needle).map(|found| (found, needle.len()))
        })
        .min_by_key(|(found, _)| *found)?;
    let rest = &brief[pos + marker_len..];
    let end_rel = rest.find(['。', '\n', ';', '；']).unwrap_or(rest.len());
    Some((pos, pos + marker_len + end_rel))
}

fn fileish_token(token: &str) -> bool {
    let token = token.trim().trim_matches(|ch| {
        matches!(ch, '`' | '"' | '\'' | '(' | ')' | '（' | '）')
    });
    if let Some(ext) = token.strip_prefix("*.") {
        return !ext.is_empty()
            && ext.chars().all(|ch| ch.is_ascii_alphanumeric());
    }
    let Some((stem, ext)) = token.rsplit_once('.') else {
        return false;
    };
    !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 8
        && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
}

/// `package.json / go.mod / requirements.txt` lists inputs. A path such as
/// `docs/rust-refactor/00-current-state.md` is one file, not a list.
fn is_inventory_filename(clause: &str, candidate: &str) -> bool {
    let Some(rel) = clause.rfind(candidate) else {
        return false;
    };
    let is_sep = |ch: char| matches!(ch, '/' | '、' | '|' | ',' | '，');
    let before = clause[..rel].trim_end().trim_end_matches(['`', '"', '\'']);
    let after = clause[rel + candidate.len()..]
        .trim_start()
        .trim_start_matches(['`', '"', '\'']);
    let left = before.trim_end_matches(is_sep).trim_end();
    let right = after.trim_start_matches(is_sep).trim_start();
    let neighbor = |text: &str, from_left: bool| -> bool {
        let token = if from_left {
            text.split(['/', '、', '|', ' ', '，', ',', '`'])
                .next_back()
                .unwrap_or("")
        } else {
            text.split(['/', '、', '|', ' ', '，', ',', '`', '。', '（', '('])
                .next()
                .unwrap_or("")
        };
        fileish_token(token)
    };
    (before.ends_with(is_sep) && neighbor(left, true))
        || (after.starts_with(is_sep) && neighbor(right, false))
}

/// A prohibition on writing files applies to inferred outputs only. A
/// read-only *source* (e.g. "只读原表，另存报告") is not a global prohibition.
pub(crate) fn forbids_file_outputs(brief: &str) -> bool {
    let lower = brief.to_ascii_lowercase();
    [
        "不要创建文件",
        "不要创建任何文件",
        "不要写文件",
        "不要写入任何文件",
        "禁止写文件",
        "不生成文件",
        "不要生成任何文件",
        "不创建任何文件",
        "不写文件",
        "无需生成文件",
        "不要生成文件",
        "仅在聊天中回复",
        "只在对话中回复",
        "in chat only",
        "chat-only reply",
        "no file output",
        "do not create files",
        "do not create any files",
        "do not write files",
        "do not write any files",
        "don't create files",
        "don't write files",
    ]
    .iter()
    .any(|cue| {
        lower.match_indices(cue).any(|(pos, _)| {
            // A location or other qualifier after the cue limits its scope
            // ("do not create files in …", "不要创建文件到…").
            let rest = lower[pos + cue.len()..].trim_start_matches([' ', '\t']);
            rest.is_empty()
                || rest.starts_with([
                    '。', '，', '；', '！', '？', '.', ',', ';', '!', '?',
                    '\n', '\r',
                ])
        })
    }) || lower.trim() == "chat only"
}

// A format mentioned in a reply instruction must not combine with a verb
// or the word "file" elsewhere in the brief to manufacture a file goal.
fn requests_markdown_file(lower: &str) -> bool {
    lower
        .split(['。', '\n', ';', '；', '，', ','])
        .any(|clause| {
            ["markdown", ".md"].into_iter().any(|marker| {
                clause.match_indices(marker).any(|(pos, _)| {
                    markdown_output_at(
                        &clause[..pos],
                        clause[pos + marker.len()..].trim_start(),
                    )
                })
            })
        })
}

fn markdown_output_at(prefix: &str, suffix: &str) -> bool {
    let Some((action, verb)) = OUTPUT_MARKERS
        .split('|')
        .filter(|verb| *verb != "to")
        .chain(["另存", "给我", "save", "export"])
        .filter_map(|verb| rfind_marker(prefix, verb).map(|pos| (pos, verb)))
        .max()
    else {
        return false;
    };
    let before = prefix[..action].trim_end();
    if [
        "不要", "不必", "无需", "禁止", "不得", "不用", "don't", "do not",
        "never",
    ]
    .iter()
    .any(|negation| before.ends_with(negation))
    {
        return false;
    }
    let complement = prefix[action + verb.len()..].trim();
    (matches!(
        verb,
        "保存"
            | "保存为"
            | "导出"
            | "导出为"
            | "写入"
            | "另存"
            | "save"
            | "save as"
            | "export"
    ) && (complement.is_empty()
        || complement.ends_with('为')
        || complement == "as"
        || complement.ends_with(" as")))
        || [
            "文件",
            "文档",
            "格式的文件",
            "格式的文档",
            "file",
            "document",
        ]
        .iter()
        .any(|noun| suffix.starts_with(noun))
}

pub fn extract_explicit_filenames(brief: &str) -> Vec<String> {
    if forbids_file_outputs(brief) {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let lower = brief.to_ascii_lowercase();
    let is_read_only_text_lookup = [
        "全文",
        "原文",
        "贴出来",
        "贴出",
        "粘贴",
        "查看",
        "读取",
        "paste",
        "print",
        "full text",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
        && ![
            "生成",
            "输出",
            "保存为",
            "导出为",
            "write",
            "save",
            "create",
        ]
        .iter()
        .any(|v| lower.contains(v));
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for ext in [
        ".pptx",
        ".docx",
        ".xlsx",
        ".pdf",
        ".csv",
        ".md",
        ".markdown",
        ".txt",
    ] {
        let is_plain_text_ext = matches!(ext, ".md" | ".markdown" | ".txt");
        if is_plain_text_ext && is_read_only_text_lookup {
            continue;
        }
        for (ext_pos, _) in lower.match_indices(ext) {
            let ext_end = ext_pos + ext.len();
            let after_ok = brief[ext_end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
            if after_ok {
                hits.push((ext_pos, ext_end));
            }
        }
    }
    hits.sort_by_key(|(pos, _)| *pos);
    let exclusive = exclusive_write_span(brief);
    let exclusive_has_hit = exclusive.is_some_and(|(start, end)| {
        hits.iter().any(|(pos, _)| *pos >= start && *pos < end)
    });
    for (ext_pos, ext_end) in hits {
        if exclusive_has_hit
            && let Some((start, end)) = exclusive
            && (ext_pos < start || ext_pos >= end)
        {
            continue;
        }
        let before = &brief[..ext_pos];
        let mut stem_start = ext_pos;
        for (idx, ch) in before.char_indices().rev() {
            if is_filename_boundary_char(ch) {
                break;
            }
            stem_start = idx;
        }
        let raw_stem = &brief[stem_start..ext_pos];
        let after_prefix = strip_chinese_filename_prefix(raw_stem);
        let trimmed_start = after_prefix.trim_start_matches('.');
        // Only strip from the left when locating `token_pos` so trailing dots
        // (e.g. `青禾方案..pptx`) never shift `token_pos` inside a UTF-8 char.
        let token_pos = ext_pos - trimmed_start.len();
        let clean_stem = trimmed_start.trim_end_matches('.');
        if clean_stem.is_empty() {
            continue;
        }
        let candidate = format!("{clean_stem}{}", &brief[ext_pos..ext_end]);
        if flowy_agent_core::is_scratch_deliverable_name(&candidate, "") {
            continue;
        }
        let prefix_full = &brief[..token_pos];
        let clause_prefix = prefix_full
            .rsplit(['。', '\n', ';', '；', '，', ','])
            .next()
            .unwrap_or(prefix_full);
        let tail_chars: String = clause_prefix
            .chars()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let after_clause = brief[ext_end..]
            .split(['。', '\n', ';', '；', '，', ','])
            .next()
            .unwrap_or("");
        if is_input_source_context(&tail_chars)
            || is_readonly_input_suffix(after_clause)
        {
            continue;
        }
        let clause = format!("{clause_prefix}{candidate}{after_clause}");
        if is_inventory_filename(&clause, &candidate)
            && !clause_requests_output(&clause)
        {
            continue;
        }
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&candidate))
        {
            out.push(candidate);
        }
    }
    out
}

pub(super) fn extract_required_items(
    brief: &str,
    explicit_filenames: &[String],
    min_slides: Option<usize>,
) -> Vec<RequiredDeliverable> {
    let mut items: Vec<RequiredDeliverable> = explicit_filenames
        .iter()
        .filter_map(|name| {
            let ext = Path::new(name)
                .extension()
                .and_then(|ext| ext.to_str())
                .map(str::to_ascii_lowercase)?;
            Some(RequiredDeliverable {
                filename: Some(name.clone()),
                extension: ext,
            })
        })
        .collect();
    let lower = brief.to_ascii_lowercase();
    let has_ext = |ext: &str, list: &[RequiredDeliverable]| {
        list.iter()
            .any(|item| item.extension.eq_ignore_ascii_case(ext))
    };
    let has_production_intent = [
        "做", "生成", "写", "交", "输出", "给", "制作", "整理", "create",
        "build", "deliver", "make", "generate", "publish",
    ]
    .iter()
    .any(|verb| lower.contains(verb));
    let negated_quote_sheet = [
        "不用做报价表",
        "不需要报价表",
        "不要报价表",
        "去掉报价表",
        "删除报价表",
    ]
    .iter()
    .any(|cue| brief.contains(cue));
    if !has_ext("xlsx", &items)
        && !has_ext("csv", &items)
        && !negated_quote_sheet
        && (brief.contains("报价表")
            || (has_production_intent
                && (lower.contains("excel") || lower.contains(".xlsx"))))
    {
        items.push(RequiredDeliverable {
            filename: None,
            extension: "xlsx".to_owned(),
        });
    }
    if !has_ext("pptx", &items)
        && (min_slides.is_some()
            || (has_production_intent && contains_deck_role_word(brief)))
    {
        items.push(RequiredDeliverable {
            filename: None,
            extension: "pptx".to_owned(),
        });
    }
    if !has_ext("docx", &items)
        && has_production_intent
        && (lower.contains("word") || lower.contains(".docx"))
    {
        items.push(RequiredDeliverable {
            filename: None,
            extension: "docx".to_owned(),
        });
    }
    if !has_ext("md", &items)
        && !has_ext("markdown", &items)
        && requests_markdown_file(&lower)
    {
        items.push(RequiredDeliverable {
            filename: None,
            extension: "md".to_owned(),
        });
    }
    items
}

pub(super) fn is_cn_numeral_char(ch: char) -> bool {
    "一二两三四五六七八九十".contains(ch)
}

const fn cn_digit(ch: char) -> Option<usize> {
    match ch {
        '一' => Some(1),
        '二' | '两' => Some(2),
        '三' => Some(3),
        '四' => Some(4),
        '五' => Some(5),
        '六' => Some(6),
        '七' => Some(7),
        '八' => Some(8),
        '九' => Some(9),
        _ => None,
    }
}

pub(super) fn parse_chinese_numeral(
    slice: &[(usize, char)],
) -> Option<(usize, usize)> {
    let first = slice.first()?.1;
    let second = slice.get(1).map(|(_, ch)| *ch);
    let third = slice.get(2).map(|(_, ch)| *ch);
    if first == '十' {
        if let Some(ones) = second.and_then(cn_digit) {
            return Some((10 + ones, 2));
        }
        return Some((10, 1));
    }
    let first_val = cn_digit(first)?;
    if second == Some('十') {
        let base = first_val * 10;
        if let Some(ones) = third.and_then(cn_digit) {
            let total = base + ones;
            return (total <= 50).then_some((total, 3));
        }
        return (base <= 50).then_some((base, 2));
    }
    Some((first_val, 1))
}
