//! Host-owned brief contract extraction and cross-revision inheritance.

use flowy_agent_core::{TrackedObject, TrackedObjectKind};

use super::resolver::{
    ResolveOutcome, build_initial_objects, resolve_contract_sync,
};
use super::{
    BTreeMap, Path, RequiredDeliverable, STRUCTURE, SlideL1Stats,
    VALUE_MISMATCH, VerifyIssue, WorkContract, push_unique,
};

/// Host-owned literal constraints extracted from user briefs and evolved
/// across follow-up revisions (§6.6, §6.7 & §12.5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BriefContract {
    pub revision: u32,
    pub min_slides: Option<usize>,
    pub expected_filenames: Vec<String>,
    pub required_items: Vec<RequiredDeliverable>,
    pub pinned_facts: BTreeMap<String, String>,
    pub objects: Vec<TrackedObject>,
}

impl BriefContract {
    #[must_use]
    pub fn from_brief(brief: &str) -> Self {
        let min_slides = extract_explicit_slide_count(brief);
        let expected_filenames = extract_explicit_filenames(brief);
        let required_items =
            extract_required_items(brief, &expected_filenames, min_slides);
        let pinned_facts = extract_pinned_facts(brief);
        let mut contract = Self {
            revision: 1,
            min_slides,
            expected_filenames,
            required_items,
            pinned_facts,
            objects: Vec::new(),
        };
        contract.objects = build_initial_objects(&contract);
        contract
    }

    /// Build a contract from `brief` and merge explicit deliverable bindings
    /// (for example filename/format constraints passed via `dispatch_work`).
    #[must_use]
    pub fn from_brief_with_required(
        brief: &str,
        extra_required: &[RequiredDeliverable],
    ) -> Self {
        let mut contract = Self::from_brief(brief);
        contract.merge_required(extra_required);
        contract
    }

    pub(crate) fn merge_required(
        &mut self,
        extra_required: &[RequiredDeliverable],
    ) {
        if extra_required.is_empty() {
            return;
        }
        let mut changed = false;
        for item in extra_required {
            if item.filename.as_deref().is_some_and(|name| {
                flowy_agent_core::is_scratch_deliverable_name(name, "")
            }) {
                continue;
            }
            let duplicate = self.required_items.iter().any(|existing| {
                existing.extension.eq_ignore_ascii_case(&item.extension)
                    && match (&existing.filename, &item.filename) {
                        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                        (None | Some(_), None) => true,
                        _ => false,
                    }
            });
            if duplicate {
                continue;
            }
            changed = true;
            if let Some(name) = &item.filename {
                if let Some(ext_slot) =
                    self.required_items.iter_mut().find(|e| {
                        e.filename.is_none()
                            && e.extension.eq_ignore_ascii_case(&item.extension)
                    })
                {
                    ext_slot.filename = Some(name.clone());
                } else {
                    self.required_items.push(item.clone());
                }
                if !self
                    .expected_filenames
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(name))
                {
                    self.expected_filenames.push(name.clone());
                }
            } else {
                self.required_items.push(item.clone());
            }
        }
        if !changed {
            return;
        }
        if self.objects.is_empty() {
            self.objects = build_initial_objects(self);
        } else {
            for candidate in build_initial_objects(self) {
                let exists = self.objects.iter().any(|obj| {
                    obj.object_id == candidate.object_id
                        || (obj
                            .extension
                            .eq_ignore_ascii_case(&candidate.extension)
                            && match (&obj.filename, &candidate.filename) {
                                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                                (None, None) => true,
                                _ => false,
                            })
                });
                if !exists {
                    self.objects.push(candidate);
                }
            }
        }
    }

    #[must_use]
    pub fn from_work_contract(contract: &WorkContract) -> Self {
        let expected_filenames: Vec<String> = contract
            .required_items
            .iter()
            .filter_map(|item| item.filename.clone())
            .collect();
        Self {
            revision: contract.revision.max(1),
            min_slides: contract.min_slides,
            expected_filenames,
            required_items: contract.required_items.clone(),
            pinned_facts: contract.pinned_facts.clone(),
            objects: contract.objects.clone(),
        }
    }

    /// Evolve a prior persisted [`WorkContract`] with a follow-up prompt.
    ///
    /// Delegates multi-object isolation, proposal guarding, and ambiguity
    /// protection to [`resolve_contract_sync`]. When a prompt is ambiguous
    /// across multiple writable deliverables, returns the prior confirmed
    /// contract unchanged rather than silently overwriting untouched files.
    #[must_use]
    pub fn evolve(previous: Option<&WorkContract>, prompt: &str) -> Self {
        match resolve_contract_sync(previous, prompt, None, 0) {
            ResolveOutcome::Resolved { contract, .. } => contract,
            ResolveOutcome::Ambiguous { .. } => previous.map_or_else(
                || Self::from_brief(prompt),
                Self::from_work_contract,
            ),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.min_slides.is_none()
            && self.expected_filenames.is_empty()
            && self.required_items.is_empty()
            && self.pinned_facts.is_empty()
            && self.objects.is_empty()
    }

    #[must_use]
    pub fn to_work_contract(&self) -> WorkContract {
        WorkContract {
            revision: self.revision.max(1),
            required_items: self.required_items.clone(),
            min_slides: self.min_slides,
            pinned_facts: self.pinned_facts.clone(),
            objects: self.objects.clone(),
        }
    }

    pub(super) fn check_filename(
        &self,
        artifact_path: &Path,
        ext: &str,
        issues: &mut Vec<VerifyIssue>,
    ) {
        let suffix = format!(".{}", ext.to_ascii_lowercase());
        let mut matches: Vec<&str> = self
            .expected_filenames
            .iter()
            .filter(|name| name.to_ascii_lowercase().ends_with(&suffix))
            .map(String::as_str)
            .collect();
        for obj in &self.objects {
            if obj.kind == TrackedObjectKind::Deliverable
                && obj.extension.eq_ignore_ascii_case(ext)
                && let Some(name) = obj.filename.as_deref()
                && !matches
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(name))
            {
                matches.push(name);
            }
        }
        if matches.is_empty() {
            return;
        }
        let actual = artifact_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !matches
            .iter()
            .any(|expected| actual.eq_ignore_ascii_case(expected))
        {
            push_unique(issues, STRUCTURE, "brief_filename");
        }
    }

    pub(super) fn check_pinned_facts_for_path(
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
    pub(super) fn check_pinned_facts(
        &self,
        observed_text: &str,
        issues: &mut Vec<VerifyIssue>,
    ) {
        let wc = self.to_work_contract();
        let observed_lower = observed_text.to_ascii_lowercase();
        // When checking text without an explicit artifact path, infer the
        // matching deliverable object if its filename stem (or unique role)
        // appears in `observed_text`.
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
            let mentions_price = normalized_doc.contains("报价")
                || normalized_doc.contains("总价")
                || normalized_doc.contains("预算")
                || normalized_doc.contains("万")
                || normalized_doc.contains("元")
                || normalized_doc.contains('¥')
                || normalized_doc.contains('$')
                || normalized_doc.contains("price")
                || normalized_doc.contains("quote");
            if (single_deliverable || mentions_price)
                && !quote_matches(&normalized_doc, expected_quote)
            {
                push_unique(issues, VALUE_MISMATCH, "brief_quote");
            }
        }
        if let Some(expected_date) = facts.get("date") {
            let mentions_date = normalized_doc.contains("日期")
                || normalized_doc.contains("202")
                || normalized_doc.contains('年')
                || normalized_doc.contains('月')
                || normalized_doc.contains("date");
            if (single_deliverable || mentions_date)
                && !date_matches(&normalized_doc, expected_date)
            {
                push_unique(issues, VALUE_MISMATCH, "brief_date");
            }
        }
    }

    pub(super) fn check_deck(
        &self,
        artifact_path: &Path,
        actual_slides: usize,
        declared_slides: usize,
        per_slide: &[SlideL1Stats],
        anchor_count: usize,
        issues: &mut Vec<VerifyIssue>,
    ) {
        if let Some(min) = self.min_slides
            && (actual_slides < min || declared_slides < min)
        {
            push_unique(issues, STRUCTURE, "brief_min_slides");
        }
        self.check_filename(artifact_path, "pptx", issues);
        if anchor_count == 0 {
            push_unique(issues, STRUCTURE, "anchors");
        }
        for slide in per_slide {
            if slide.non_empty_shapes == 0 {
                push_unique(
                    issues,
                    STRUCTURE,
                    &format!("slide_{}_empty", slide.index),
                );
            } else {
                if !slide.has_title {
                    push_unique(
                        issues,
                        STRUCTURE,
                        &format!("slide_{}_title", slide.index),
                    );
                }
                if !slide.has_body {
                    push_unique(
                        issues,
                        STRUCTURE,
                        &format!("slide_{}_body", slide.index),
                    );
                }
            }
        }
    }
}

pub(super) fn contains_deck_role_word(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("ppt")
        || lower.contains("slide")
        || lower.contains("deck")
        || text.contains("幻灯片")
    {
        return true;
    }
    let scrubbed = text.replace("汇报日期", "").replace("汇报时间", "");
    scrubbed.contains("汇报")
}

pub(super) fn extract_explicit_slide_count(brief: &str) -> Option<usize> {
    let brief_lower = brief.to_ascii_lowercase();
    let mentions_deck_context = contains_deck_role_word(brief);
    let mentions_non_deck_doc = brief_lower.contains("word")
        || brief_lower.contains(".docx")
        || brief_lower.contains(".pdf");
    let chars: Vec<(usize, char)> = brief.char_indices().collect();
    let mut matches: Vec<usize> = Vec::new();
    for idx in 0..chars.len() {
        // Skip ordinals ("第1页"/"第十二页") and middle digits of multi-char
        // Chinese numerals ("十五页" -> parse "十五"=15 at idx of '十', skip '五').
        if idx > 0 {
            let prev_ch = chars[idx - 1].1;
            if prev_ch == '第' || is_cn_numeral_char(prev_ch) {
                continue;
            }
        }
        let prefix_start = idx.saturating_sub(8);
        let prefix_slice: String =
            chars[prefix_start..idx].iter().map(|(_, c)| *c).collect();
        let prefix_lower = prefix_slice.to_ascii_lowercase();
        if [
            "参考",
            "旧",
            "原",
            "对比",
            "已有",
            "那份",
            "这份",
            "附件",
            "不超过",
            "不要超过",
            "最多",
            "至多",
            "少于",
            "at most",
            "no more than",
            "under ",
            "max ",
        ]
        .iter()
        .any(|marker| prefix_lower.contains(marker))
        {
            continue;
        }
        let (byte_pos, ch) = chars[idx];
        let (num, end_idx, allow_en) = if ch.is_ascii_digit() {
            if idx > 0 && chars[idx - 1].1.is_ascii_digit() {
                continue;
            }
            let mut end = idx;
            while end < chars.len() && chars[end].1.is_ascii_digit() {
                end += 1;
            }
            let end_byte = chars.get(end).map_or(brief.len(), |(pos, _)| *pos);
            let Ok(num) = brief[byte_pos..end_byte].parse::<usize>() else {
                continue;
            };
            if !(1..=50).contains(&num) {
                continue;
            }
            (num, end, true)
        } else if let Some((num, len)) = parse_chinese_numeral(&chars[idx..]) {
            (num, idx + len, false)
        } else {
            continue;
        };
        let next_byte = chars.get(end_idx).map_or(brief.len(), |(pos, _)| *pos);
        let rest = brief[next_byte..].trim_start_matches([' ', '\t', '-']);
        let rest_lower = rest.to_ascii_lowercase();
        // Skip upper-bound constraints ("3页以内") and non-PPT document page
        // counts ("15页财报", "5页的Word报告").
        let is_non_deck_or_upper_bound = [
            "页以内",
            "页以下",
            "页之内",
            "页左右",
            "页word",
            "页的word",
            "页文档",
            "页的文档",
            "页报告",
            "页的报告",
            "页财报",
            "页的财报",
            "页合同",
            "页论文",
            "页pdf",
            "页的pdf",
            "页材料",
            "页手册",
            "页附件",
        ]
        .iter()
        .any(|suffix| rest_lower.starts_with(suffix));
        if is_non_deck_or_upper_bound {
            continue;
        }
        let is_explicit_cn_slide_unit = rest_lower.starts_with("张ppt")
            || rest.starts_with("张幻灯片")
            || rest_lower.starts_with("页ppt")
            || rest.starts_with("页幻灯片")
            || rest_lower.starts_with("页的ppt");
        let is_bare_cn_page = rest.starts_with('页')
            && (!mentions_non_deck_doc || mentions_deck_context);
        let is_en_unit = allow_en && {
            ["slides", "slide"].iter().any(|unit| {
                rest_lower.strip_prefix(unit).is_some_and(|after| {
                    after
                        .chars()
                        .next()
                        .is_none_or(|c| !c.is_ascii_alphanumeric())
                })
            })
        };
        if is_explicit_cn_slide_unit || is_bare_cn_page || is_en_unit {
            matches.push(num);
        }
    }
    if matches.len() >= 2 {
        let has_change_cue = [
            "改",
            "调",
            "精简",
            "缩减",
            "提炼成",
            "浓缩成",
            "压缩到",
            "压缩成",
            "变",
            "至",
            "到",
            "->",
            "→",
            " to ",
        ]
        .iter()
        .any(|cue| brief_lower.contains(cue));
        if has_change_cue {
            return matches.last().copied();
        }
    }
    matches.into_iter().max()
}

const fn is_cn_numeral_char(ch: char) -> bool {
    matches!(
        ch,
        '一' | '二'
            | '两'
            | '三'
            | '四'
            | '五'
            | '六'
            | '七'
            | '八'
            | '九'
            | '十'
    )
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

pub(super) fn is_rename_prompt(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    ["改名", "重命名", "更名", "rename", "文件名改"]
        .iter()
        .any(|marker| lower.contains(marker))
        || (prompt.contains("文件名")
            && ["改", "换", "变"].iter().any(|verb| prompt.contains(verb)))
}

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

const INPUT_MARKERS: &[&str] = &[
    "根据",
    "基于",
    "参考",
    "读取",
    "打开",
    "上传了",
    "上传",
    "附件",
    "已有",
    "按照",
    "按",
    "依据",
    "从",
    "由",
    "原有",
    "原",
    "based on",
    "using",
    "from",
    "read",
    "open",
    "uploaded",
];

const OUTPUT_MARKERS: &[&str] = &[
    "生成",
    "输出",
    "制作",
    "整理",
    "保存为",
    "导出为",
    "写入",
    "保存",
    "创建",
    "命名为",
    "改名为",
    "重命名为",
    "更名为",
    "改为",
    "改成",
    "交付",
    "做",
    "写",
    "叫",
    "create",
    "build",
    "make",
    "generate",
    "deliver",
    "publish",
    "save as",
    "write",
    "rename to",
    "to",
    "output",
];

fn marker_positions(prefix: &str) -> (Option<usize>, Option<usize>) {
    let lower = prefix.to_ascii_lowercase();
    let last_input = INPUT_MARKERS
        .iter()
        .filter_map(|marker| rfind_marker(&lower, marker))
        .max();
    let last_output = OUTPUT_MARKERS
        .iter()
        .filter_map(|marker| rfind_marker(&lower, marker))
        .max();
    (last_input, last_output)
}

fn is_input_source_context(prefix: &str) -> bool {
    let (last_input, last_output) = marker_positions(prefix);
    let Some(in_pos) = last_input else {
        return false;
    };
    last_output.is_none_or(|out_pos| in_pos > out_pos)
}

fn clause_requests_output(prefix: &str) -> bool {
    marker_positions(prefix).1.is_some()
}

const fn is_filename_boundary_char(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '，' | '。'
                | '；'
                | '：'
                | '！'
                | '？'
                | '（'
                | '）'
                | '【'
                | '】'
                | '《'
                | '》'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '、'
                | ','
                | ';'
                | ':'
                | '!'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '"'
                | '\''
                | '`'
                | '/'
                | '\\'
                | '|'
        )
}

fn strip_chinese_filename_prefix(stem: &str) -> &str {
    // Strip leading Chinese phrasing verbs/classifiers and embedded clause
    // quantifiers (e.g. "请帮青禾项目做一份报价表和三页青禾项目报价汇报" ->
    // "青禾项目报价汇报", "另做一份三页的青禾项目内部讨论稿" ->
    // "青禾项目内部讨论稿", "保留青禾项目报价汇报" -> "青禾项目报价汇报").
    const PHRASING_PREFIXES: &[&str] = &[
        "请帮我做一份",
        "帮我做一份",
        "帮我写一份",
        "帮我生成一份",
        "请做一份",
        "另做一份",
        "再做一份",
        "另写一份",
        "再写一份",
        "另生成一份",
        "做一份",
        "写一份",
        "生成一份",
        "制作一份",
        "输出一份",
        "请帮我",
        "请帮",
        "另做",
        "再做",
        "先保留",
        "保留",
        "仅把",
        "只把",
        "同步把",
        "保存为",
        "导出为",
        "命名为",
        "改名为",
        "重命名为",
        "更名为",
        "改为",
        "改成",
        "生成",
        "制作",
        "输出",
        "交付",
        "打开",
        "读取",
        "上传了",
        "上传",
        "一份",
        "一个",
        "仅",
        "只",
        "叫",
        "把",
        "将",
        "做",
        "写",
    ];
    let mut cur = stem;
    // Strip embedded clause prefix ending at the last slide/document quantifier
    // (e.g. "...报价表和三页|青禾项目报价汇报" or "...三页的|青禾项目内部讨论稿").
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
        for prefix in PHRASING_PREFIXES {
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

pub fn extract_explicit_filenames(brief: &str) -> Vec<String> {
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
        // Look back up to 40 chars before this filename (stopping at sentence
        // boundaries) to ignore input source files like "根据 source.csv 做 q3.pptx".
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
        if is_input_source_context(&tail_chars) {
            continue;
        }
        // A slash or comma list of filenames is an inventory of inputs unless
        // this same clause asks to create those files. `clause_prefix` stops
        // at the filename, so the following words have to be included too.
        let after_clause = brief[ext_end..]
            .split(['。', '\n', ';', '；', '，', ','])
            .next()
            .unwrap_or("");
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
        && has_production_intent
        && (lower.contains("markdown") || lower.contains(".md"))
        && (brief.contains("文件")
            || brief.contains("文档")
            || brief.contains("保存")
            || brief.contains("导出")
            || lower.contains("file"))
    {
        items.push(RequiredDeliverable {
            filename: None,
            extension: "md".to_owned(),
        });
    }
    items
}

pub(super) fn extract_pinned_facts(brief: &str) -> BTreeMap<String, String> {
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

pub(super) fn extract_quote_fact(brief: &str) -> Option<String> {
    let lower = brief.to_ascii_lowercase();
    let mut all_matches: Vec<(usize, String)> = Vec::new();
    for keyword in ["报价", "总价", "预算", "quote", "price"] {
        for (pos, _) in lower.match_indices(keyword) {
            let after = &brief[pos + keyword.len()..];
            // Skip document nouns such as "报价表" / "报价单".
            if after.starts_with('表') || after.starts_with('单') {
                continue;
            }
            // Limit scan to the current clause without breaking thousand
            // separators like `350,000`.
            let clause = split_quote_clause(after);
            let window: String = clause.chars().take(48).collect();
            let chars: Vec<(usize, char)> = window.char_indices().collect();
            // Collect valid price numbers in this clause: `(start_char_idx,
            // end_char_idx, formatted_quote)`.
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
                let is_non_currency_unit = tail.starts_with('页')
                    || tail.starts_with('张')
                    || tail.starts_with('年')
                    || tail.starts_with('月')
                    || tail.starts_with('日')
                    || tail.starts_with('期')
                    || tail.starts_with('%')
                    || tail.starts_with('倍')
                    || tail.starts_with('人')
                    || tail.starts_with('个')
                    || tail.starts_with("小时")
                    || tail.starts_with('天')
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
                    || matches!(
                        c,
                        ':' | '：'
                            | '='
                            | '为'
                            | '是'
                            | '约'
                            | '共'
                            | '改'
                            | '成'
                            | '调'
                            | '整'
                            | '变'
                            | '更'
                            | '新'
                            | '至'
                            | '到'
                            | '从'
                            | '由'
                            | '¥'
                            | '￥'
                            | '$'
                            | '('
                            | '（'
                            | 't'
                            | 'o'
                    )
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

pub(super) fn extract_date_fact(brief: &str) -> Option<String> {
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
            let preceded_by_digit =
                y_start > 0 && chars[y_start - 1].1.is_ascii_digit();
            if preceded_by_digit {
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
        // A date range ("复盘 2025-01-01 上线以来到 2026-06-30") is not a single
        // pinned document date; avoid false hard-blocks on summaries.
        let is_range = ["以来", "至今", "到", "至", "~"]
            .iter()
            .any(|marker| brief.contains(marker));
        if is_range {
            return None;
        }
    }
    matches.first().map(|(_, date)| date.clone())
}

pub(super) fn compact_text(input: &str) -> String {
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
                    // Allow sentence-ending periods (`350000.`) and zero
                    // fractional decimals (`350000.00`), while rejecting
                    // distinct decimal values (`350000.5` / `35.5`).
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

pub(super) fn quote_matches(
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

pub(super) fn date_matches(normalized_doc: &str, expected_date: &str) -> bool {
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
