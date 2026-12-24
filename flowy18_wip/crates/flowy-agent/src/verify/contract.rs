//! Host-owned brief contract model, construction, revision evolution, and slide-count rules.

mod assertion_eval;
mod schema_rules;
pub(crate) use schema_rules::forbids_file_outputs;

use std::collections::BTreeMap;
use std::path::Path;

use flowy_agent_core::{
    RequiredDeliverable, TrackedObject, TrackedObjectKind, WorkContract,
};

use super::ooxml::{SlideL1Stats, push_unique};
use super::resolver::{
    ResolveOutcome, build_initial_objects, resolve_contract_sync,
};
use super::{STRUCTURE, VerifyIssue};

#[cfg(test)]
pub(in crate::verify) use self::assertion_eval::{
    compact_text, date_matches, quote_matches,
};
pub(in crate::verify) use self::assertion_eval::{
    extract_date_fact, extract_pinned_facts, extract_quote_fact,
};
pub use self::schema_rules::{
    extract_explicit_filenames, parse_deliverable_specs,
};
use self::schema_rules::{
    extract_required_items, is_cn_numeral_char, parse_chinese_numeral,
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
        let pinned_facts = extract_pinned_facts(brief);
        if schema_rules::forbids_file_outputs(brief) {
            return Self {
                revision: 1,
                min_slides,
                pinned_facts,
                ..Self::default()
            };
        }
        let expected_filenames = extract_explicit_filenames(brief);
        let required_items =
            extract_required_items(brief, &expected_filenames, min_slides);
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

    /// Build a contract from `brief` using `extra_required` as the
    /// authoritative deliverable set when non-empty (preserving `min_slides`
    /// and `pinned_facts` from `brief` without adding heuristic filename
    /// guesses on top of explicit deliverables).
    #[must_use]
    pub fn from_brief_with_required(
        brief: &str,
        extra_required: &[RequiredDeliverable],
    ) -> Self {
        let mut contract = Self::from_brief(brief);
        if !extra_required.is_empty() {
            contract.replace_required(extra_required);
        }
        contract
    }

    pub(crate) fn replace_required(
        &mut self,
        explicit_required: &[RequiredDeliverable],
    ) {
        if explicit_required.is_empty() {
            return;
        }
        self.required_items.clear();
        self.expected_filenames.clear();
        self.objects.clear();
        self.merge_required(explicit_required);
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

    /// Keep file deliverables that were already declared. Names found only in
    /// the latest instructions are not added.
    pub(crate) fn retain_declared_files(
        &mut self,
        previous: Option<&WorkContract>,
    ) {
        if let Some(previous) = previous {
            self.required_items.clone_from(&previous.required_items);
            self.expected_filenames = previous
                .required_items
                .iter()
                .filter_map(|item| item.filename.clone())
                .collect();
            self.objects.clone_from(&previous.objects);
        } else {
            self.required_items.clear();
            self.expected_filenames.clear();
            self.objects
                .retain(|obj| obj.kind != TrackedObjectKind::Deliverable);
        }
    }

    #[must_use]
    pub fn to_work_contract(&self) -> WorkContract {
        WorkContract {
            revision: self.revision.max(1),
            required_items: self.required_items.clone(),
            min_slides: self.min_slides,
            pinned_facts: self.pinned_facts.clone(),
            objects: self.objects.clone(),
            goal_capability: None,
        }
    }

    pub(in crate::verify) fn check_filename(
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
            if let Some(name) = deliverable_filename_matches_ext(obj, ext)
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

    pub(in crate::verify) fn check_deck(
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

pub(in crate::verify) fn contains_deck_role_word(text: &str) -> bool {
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

pub(in crate::verify) fn extract_explicit_slide_count(
    brief: &str,
) -> Option<usize> {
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
        const SKIP_PREFIXES: &str = "参考|旧|原|对比|已有|那份|这份|附件|不超过|不要超过|最多|至多|少于|at most|no more than|under |max ";
        if SKIP_PREFIXES
            .split('|')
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
        const NON_DECK_OR_UPPER_SUFFIXES: &str = "页以内|页以下|页之内|页左右|页word|页的word|页文档|页的文档|页报告|页的报告|页财报|页的财报|页合同|页论文|页pdf|页的pdf|页材料|页手册|页附件";
        if NON_DECK_OR_UPPER_SUFFIXES
            .split('|')
            .any(|suffix| rest_lower.starts_with(suffix))
        {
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
        const CHANGE_CUES: &str =
            "改|调|精简|缩减|提炼成|浓缩成|压缩到|压缩成|变|至|到|->|→| to ";
        if CHANGE_CUES.split('|').any(|cue| brief_lower.contains(cue)) {
            return matches.last().copied();
        }
    }
    matches.into_iter().max()
}

pub(in crate::verify) fn is_rename_prompt(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    ["改名", "重命名", "更名", "rename", "文件名改"]
        .iter()
        .any(|marker| lower.contains(marker))
        || (prompt.contains("文件名")
            && ["改", "换", "变"].iter().any(|verb| prompt.contains(verb)))
}

fn deliverable_filename_matches_ext<'a>(
    obj: &'a TrackedObject,
    ext: &str,
) -> Option<&'a str> {
    if obj.kind == TrackedObjectKind::Deliverable
        && obj.extension.eq_ignore_ascii_case(ext)
    {
        obj.filename.as_deref()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::BriefContract;
    use flowy_agent_core::{RequiredDeliverable, WorkContract};

    #[test]
    fn directory_restriction_keeps_requested_outputs() {
        for brief in [
            "Do not create files in the source directory. Save a copy as report.xlsx",
            "不要创建文件到源目录，另存为 report.xlsx",
        ] {
            let contract = BriefContract::from_brief(brief);
            assert_eq!(contract.expected_filenames, ["report.xlsx"], "{brief}");
        }
    }

    #[test]
    fn file_prohibition_only_suppresses_inferred_outputs() {
        let brief = "核对十页 PPT，报价 30 万，不要创建文件。";
        let inferred = BriefContract::from_brief(brief);
        assert!(inferred.required_items.is_empty());
        assert!(inferred.objects.is_empty());
        let explicit = RequiredDeliverable {
            filename: Some("slides.pptx".into()),
            extension: "pptx".into(),
        };
        let contract =
            BriefContract::from_brief_with_required(brief, &[explicit]);
        assert_eq!(contract.min_slides, Some(10));
        assert!(contract.pinned_facts.contains_key("quote"));
        assert_eq!(contract.expected_filenames, ["slides.pptx"]);
    }

    #[test]
    fn markdown_reply_keeps_only_the_named_output() {
        for brief in [
            "Save the results to report.pdf and reply in Markdown",
            "保存到 report.pdf 并用 Markdown 回复",
        ] {
            let contract = BriefContract::from_brief(brief);
            assert_eq!(contract.expected_filenames, ["report.pdf"]);
            assert_eq!(contract.required_items.len(), 1, "{brief}");
        }
    }

    #[test]
    fn markdown_output_after_markdown_input_is_required() {
        for brief in [
            "读取 Markdown 内容并生成 Markdown 文件",
            "Read Markdown and create a Markdown file",
        ] {
            let contract = BriefContract::from_brief(brief);
            assert_eq!(contract.required_items.len(), 1, "{brief}");
            assert_eq!(contract.required_items[0].extension, "md");
        }
    }

    #[test]
    fn chat_markdown_is_not_a_file_contract() {
        for brief in [
            "用 glob 扫描当前工作区，定位这个项目的 UI，只读，不要创建文件。请调查并返回（Markdown，简洁）。样式写在哪里？不要写文件。",
            "查看文件，给出 Markdown 格式的建议",
            "只读分析，列出所有文件和行号，输出 Markdown 表格",
            "不要生成 Markdown 文件，直接回答",
            "Read source.xlsx and give a Markdown summary in chat only.",
            "Inspect the files and generate a Markdown reply.",
        ] {
            let contract = BriefContract::from_brief(brief);
            assert!(
                contract.required_items.is_empty(),
                "{brief}: {contract:?}"
            );
            assert!(contract.objects.is_empty(), "{brief}");
        }
    }

    #[test]
    fn explicit_and_mixed_file_requests_keep_their_contract() {
        for brief in [
            "整理成 Markdown 文件",
            "Build a Markdown file",
            "只读分析源文件，另存为 Markdown 文件",
            "生成一个 Markdown 文档",
            "保存为 Markdown",
            "Read the input, then export a Markdown file.",
            "只读分析，生成 report.md",
            "不要创建文件夹，保存为 Markdown 文件",
        ] {
            let contract = BriefContract::from_brief(brief);
            assert_eq!(
                contract.required_items.len(),
                1,
                "{brief}: {contract:?}"
            );
            assert_eq!(contract.required_items[0].extension, "md");
        }
        let explicit = RequiredDeliverable {
            filename: Some("report.md".into()),
            extension: "md".into(),
        };
        let contract = BriefContract::from_brief_with_required(
            "chat only",
            std::slice::from_ref(&explicit),
        );
        assert_eq!(contract.required_items, vec![explicit]);
    }

    #[test]
    fn retain_declared_files_keeps_only_previously_declared_names() {
        let brief = "生成十页，报价 30 万，并保存 新文件.docx";
        let mut evolved = BriefContract::from_brief(brief);
        assert!(
            evolved
                .expected_filenames
                .iter()
                .any(|name| name.ends_with("新文件.docx")),
            "{:?}",
            evolved.expected_filenames
        );
        let slides = evolved.min_slides;
        let facts = evolved.pinned_facts.clone();
        evolved.retain_declared_files(None);
        assert_eq!(evolved.required_items, Vec::new());
        assert_eq!(evolved.expected_filenames, Vec::<String>::new());
        assert_eq!(evolved.min_slides, slides);
        assert_eq!(evolved.pinned_facts, facts);

        let previous = WorkContract {
            required_items: vec![RequiredDeliverable {
                filename: Some("已声明.md".into()),
                extension: "md".into(),
            }],
            ..WorkContract::default()
        };
        let mut next = BriefContract::from_brief("另外生成 另一份.docx");
        let follow_slides = next.min_slides;
        next.retain_declared_files(Some(&previous));
        assert_eq!(
            next.required_items
                .iter()
                .filter_map(|item| item.filename.clone())
                .collect::<Vec<_>>(),
            vec!["已声明.md".to_owned()]
        );
        assert_eq!(next.min_slides, follow_slides);
        assert!(
            !next
                .expected_filenames
                .iter()
                .any(|name| name.contains("另一份"))
        );
    }
}
