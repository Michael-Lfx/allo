//! Classification of verified human directives for checkpoint retention.
//!
//! Separates explicit constraints, corrections/confirmations, non-final
//! disclaimers, and standalone trial markers (ignoring identifiers/filenames
//! like `draft_quote.xlsx`) so genuine directives survive compaction without
//! promoting tentative trial estimates into authoritative facts.

use std::collections::HashSet;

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

pub(super) fn has_hypothetical_or_trial_context(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CJK_HYPOTHETICAL: &[&str] = &[
        "仅作试算",
        "仅作参考",
        "仅供参考",
        "试算",
        "假如",
        "假设",
        "先试试",
        "试试看",
        "暂定",
    ];
    if CJK_HYPOTHETICAL.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    const ASCII_PHRASE_HYPOTHETICAL: &[&str] =
        &["rough estimate", "what if", "example only"];
    if ASCII_PHRASE_HYPOTHETICAL
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }
    const ASCII_WORD_HYPOTHETICAL: &[&str] =
        &["trial", "hypothetical", "tentative", "placeholder"];
    ASCII_WORD_HYPOTHETICAL
        .iter()
        .any(|marker| contains_standalone_ascii(&lower, marker))
}

pub(super) fn has_soft_trial_word(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CJK_TRIAL: &[&str] = &[
        "试算",
        "草稿",
        "草案",
        "假如",
        "假设",
        "暂定",
        "先试试",
        "试试看",
    ];
    if CJK_TRIAL.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    const ASCII_PHRASE_TRIAL: &[&str] = &["rough estimate", "what if"];
    if ASCII_PHRASE_TRIAL
        .iter()
        .any(|marker| lower.contains(marker))
    {
        return true;
    }
    const ASCII_TRIAL: &[&str] =
        &["draft", "trial", "hypothetical", "tentative", "placeholder"];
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
        let after_ok = end == bytes.len()
            || !is_identifier_or_path_byte(bytes[end])
            || (bytes[end] == b'.'
                && !bytes.get(end + 1).is_some_and(u8::is_ascii_alphanumeric));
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

fn has_prohibition_marker(cleaned_lower: &str) -> bool {
    const PROHIBITION_MARKERS: &[&str] = &[
        "暂不",
        "先不发送",
        "先不外发",
        "先不提交",
        "先不发布",
        "先不推送",
        "先不修改",
        "先不改动",
        "先不删除",
        "先不覆盖",
        "先不执行",
        "先别",
        "不要",
        "不能",
        "不得",
        "禁止",
        "严禁",
        "不可",
        "请勿",
        "切勿",
        "勿发",
        "勿删",
        "勿改",
        "勿动",
        "别发",
        "别删",
        "别改",
        "别动",
        "别覆盖",
        "不发送",
        "不外发",
        "不提交",
        "不发布",
        "不推送",
        "不删除",
        "不覆盖",
        "不修改",
        "不改动",
        "不执行",
        "未经",
        "do not",
        "don't",
        "never",
        "must not",
        "cannot",
        "can't",
        "shall not",
        "forbid",
        "prohibit",
        "hold off",
        "not send",
        "no send",
        "without confirmation",
        "without approval",
        "wait for confirmation",
        "wait for approval",
        "before sending",
        "before publishing",
    ];
    PROHIBITION_MARKERS
        .iter()
        .any(|marker| cleaned_lower.contains(marker))
}

pub(super) fn is_prohibition_constraint(text: &str) -> bool {
    let cleaned = strip_negated_disclaimers(&text.to_ascii_lowercase());
    has_prohibition_marker(&cleaned)
}

pub(super) fn is_explicit_constraint(text: &str) -> bool {
    let cleaned = strip_negated_disclaimers(&text.to_ascii_lowercase());
    if has_prohibition_marker(&cleaned) {
        return true;
    }
    const AFFIRMATIVE_CONSTRAINT_MARKERS: &[&str] = &[
        "保留",
        "务必",
        "必须",
        "仅限",
        "只能",
        "保持",
        "遵循",
        "要求",
        "约束",
        "规则",
        "公式",
        "只读",
        "严格",
        "一律",
        "待我确认",
        "等我确认",
        "需我确认",
        "需要我确认",
        "须经确认",
        "constraint",
        "must",
        "always",
        "keep",
        "preserve",
        "intact",
        "require",
        "formula",
        "strictly",
        "read-only",
        "only use",
        "only modify",
        "only edit",
        "only read",
        "only touch",
    ];
    AFFIRMATIVE_CONSTRAINT_MARKERS
        .iter()
        .any(|marker| cleaned.contains(marker))
}

/// Returns `true` when an untruncated plain human turn (already filtered of
/// tentative trials, constraints, and explicit corrections) is a concise,
/// declarative follow-up directive eligible to supersede an earlier correction
/// as `(latest update)` — excluding truncated bulk dumps, repetitive padding,
/// bare acknowledgments/continuations, and pure questions.
pub(super) fn is_substantive_fallback_directive(
    trimmed: &str,
    max_intact_chars: usize,
) -> bool {
    let collapsed: String =
        trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    let char_count = collapsed.chars().count();
    if char_count == 0 || char_count > max_intact_chars {
        return false;
    }
    if !collapsed.chars().any(char::is_alphanumeric) {
        return false;
    }
    if ends_with_question_mark(&collapsed) {
        return false;
    }
    if is_repetitive_filler(&collapsed) {
        return false;
    }
    !is_bare_acknowledgment_or_continuation(&collapsed)
}

fn ends_with_question_mark(collapsed: &str) -> bool {
    let trimmed = collapsed.trim_end_matches(|ch: char| {
        ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\''
                    | ')'
                    | ']'
                    | '}'
                    | '”'
                    | '’'
                    | '）'
                    | '】'
                    | '」'
                    | '』'
            )
    });
    trimmed.ends_with(['?', '？'])
}

fn is_repetitive_filler(collapsed: &str) -> bool {
    let chars: Vec<char> =
        collapsed.chars().filter(|ch| !ch.is_whitespace()).collect();
    if chars.len() < 8 {
        return false;
    }
    let mut max_run = 1_usize;
    let mut run = 1_usize;
    for pair in chars.windows(2) {
        if pair[0] == pair[1] {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 1;
        }
    }
    if max_run >= 16
        || (max_run >= 12 && max_run.saturating_mul(2) >= chars.len())
    {
        return true;
    }
    if chars.len() < 24 {
        return false;
    }
    let total_bigrams = chars.len() - 1;
    let unique_bigrams: HashSet<(char, char)> =
        chars.windows(2).map(|w| (w[0], w[1])).collect();
    unique_bigrams.len().saturating_mul(4) < total_bigrams
}

fn is_bare_acknowledgment_or_continuation(collapsed: &str) -> bool {
    let normalized = collapsed
        .trim_matches(|ch: char| {
            ch.is_ascii_punctuation()
                || ch.is_whitespace()
                || matches!(
                    ch,
                    '。' | '，'
                        | '！'
                        | '？'
                        | '、'
                        | '；'
                        | '：'
                        | '～'
                        | '…'
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                )
        })
        .to_ascii_lowercase();
    const BARE_CHATTER: &[&str] = &[
        "好",
        "好的",
        "好哒",
        "收到",
        "明白",
        "知道了",
        "了解",
        "谢谢",
        "感谢",
        "行",
        "可以",
        "嗯",
        "嗯嗯",
        "没问题",
        "继续",
        "请继续",
        "继续吧",
        "下一步",
        "ok",
        "okay",
        "k",
        "yes",
        "yep",
        "yeah",
        "sure",
        "thanks",
        "thank you",
        "thx",
        "got it",
        "noted",
        "roger",
        "continue",
        "please continue",
        "go on",
        "go ahead",
        "next",
        "proceed",
        "done",
        "sounds good",
        "looks good",
        "lgtm",
        "hi",
        "hello",
    ];
    BARE_CHATTER.contains(&normalized.as_str())
}
