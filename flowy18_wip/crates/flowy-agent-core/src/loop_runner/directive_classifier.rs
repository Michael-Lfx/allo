//! Classification of verified human directives for checkpoint retention.
//!
//! Separates explicit constraints, corrections/confirmations, non-final
//! disclaimers, and standalone trial markers (ignoring identifiers/filenames
//! like `draft_quote.xlsx`) so genuine directives survive compaction without
//! promoting tentative trial estimates into authoritative facts.

pub(super) fn has_non_final_disclaimer(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const DISCLAIMERS: &[&str] = &[
        "仅作试算",
        "仅作草稿",
        "仅作参考",
        "仅供参考",
        "不代表最终",
        "并非最终",
        "不是最终",
        "尚未确认",
        "未确认",
        "待确认",
        "暂不确认",
        "不要确认",
        "not final",
        "unconfirmed",
        "not confirmed",
        "do not confirm",
        "don't confirm",
        "example only",
    ];
    DISCLAIMERS.iter().any(|marker| lower.contains(marker))
}

pub(super) fn has_soft_trial_word(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CJK_TRIAL: &[&str] =
        &["试算", "草稿", "草案", "假如", "假设", "暂定", "先试试"];
    if CJK_TRIAL.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    const ASCII_TRIAL: &[&str] = &[
        "draft",
        "trial",
        "hypothetical",
        "tentative",
        "rough estimate",
        "what if",
        "placeholder",
    ];
    ASCII_TRIAL
        .iter()
        .any(|marker| contains_standalone_ascii(&lower, marker))
}

fn contains_standalone_ascii(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut offset = 0_usize;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + needle.len();
        let before_ok =
            start == 0 || !is_identifier_or_path_byte(bytes[start - 1]);
        let after_ok =
            end == bytes.len() || !is_identifier_or_path_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        offset = start + 1;
    }
    false
}

const fn is_identifier_or_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(byte, b'_' | b'-' | b'/' | b'\\' | b'.')
}

fn strip_negated_disclaimers(lower: &str) -> String {
    const NEGATED_PHRASES: &[&str] = &[
        "不代表最终确认",
        "并非最终确认",
        "不是最终确认",
        "不代表最终",
        "并非最终",
        "不是最终",
        "尚未确认",
        "未确认",
        "待确认",
        "暂不确认",
        "不要确认",
        "not final",
        "not confirmed",
        "unconfirmed",
        "do not confirm",
        "don't confirm",
    ];
    let mut cleaned = lower.to_owned();
    for phrase in NEGATED_PHRASES {
        cleaned = cleaned.replace(phrase, " ");
    }
    cleaned
}

pub(super) fn is_human_correction(text: &str) -> bool {
    let cleaned = strip_negated_disclaimers(&text.to_ascii_lowercase());
    const CORRECTION_MARKERS: &[&str] = &[
        "改为",
        "改成",
        "更新为",
        "更新成",
        "调整为",
        "调整成",
        "修改为",
        "修改成",
        "换为",
        "换成",
        "变更",
        "不再",
        "修正",
        "更正",
        "作废",
        "废止",
        "取消",
        "推翻",
        "覆盖",
        "取代",
        "改用",
        "最终",
        "确认",
        "正式",
        "定稿",
        "为准",
        "最新",
        "不含",
        "instead",
        "no longer",
        "wrong",
        "update",
        "updated",
        "change to",
        "changed to",
        "revise",
        "revised",
        "correct",
        "correction",
        "override",
        "supersede",
        "replace",
        "obsolete",
        "confirmed",
        "confirm",
        "final",
        "actually",
    ];
    CORRECTION_MARKERS
        .iter()
        .any(|marker| cleaned.contains(marker))
}

pub(super) fn is_explicit_constraint(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CONSTRAINT_MARKERS: &[&str] = &[
        "保留",
        "务必",
        "必须",
        "不要",
        "不能",
        "不得",
        "禁止",
        "严禁",
        "不可",
        "仅限",
        "只能",
        "保持",
        "遵循",
        "要求",
        "约束",
        "规则",
        "公式",
        "constraint",
        "must",
        "do not",
        "don't",
        "never",
        "always",
        "keep",
        "preserve",
        "intact",
        "require",
        "forbid",
        "prohibit",
        "formula",
        "strictly",
        "read-only",
        "only use",
        "only modify",
        "only edit",
    ];
    CONSTRAINT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}
