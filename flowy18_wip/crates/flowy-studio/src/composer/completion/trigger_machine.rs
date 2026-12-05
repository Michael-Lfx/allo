//! Pure-Rust `@` / `/` / `$` composer completion trigger state machine.
//!
//! Handles CJK no-space triggers (`帮我看看@报告`, `用/总结`), false-positive
//! suppression (emails, URLs, filesystem paths, currency `$100`, LaTeX math,
//! inline/fenced code blocks, and existing inline token spans), and `Esc`
//! dismissal sequence memory.

use std::ops::Range;

/// Active completion trigger sigil.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriggerKind {
    /// `@` context mention trigger.
    Mention,
    /// `/` slash command & skill trigger.
    Slash,
    /// Optional `$` context mention alias.
    DollarAlias,
}

impl TriggerKind {
    #[must_use]
    pub const fn sigil(self) -> char {
        match self {
            Self::Mention => '@',
            Self::Slash => '/',
            Self::DollarAlias => '$',
        }
    }

    /// Whether this trigger routes to `@` mention search (including `$` alias).
    #[must_use]
    pub const fn is_mention_search(self) -> bool {
        matches!(self, Self::Mention | Self::DollarAlias)
    }
}

/// Matched trigger range and current filter query at the editor caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerMatch {
    pub kind: TriggerKind,
    /// Byte offset of the trigger character (`@`, `/`, or `$`).
    pub trigger_byte: usize,
    /// Full byte range (`trigger_byte..caret_byte`) replaced on acceptance.
    pub replace_range: Range<usize>,
    /// Text typed after the sigil up to the caret.
    pub query: String,
    /// Whether this trigger sits at the start of the composer input (only
    /// optional whitespace before it and zero preceding inline tokens).
    pub at_prompt_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DismissedTrigger {
    kind: TriggerKind,
    trigger_byte: usize,
}

/// Stateful evaluator tracking `Esc`-dismissed trigger occurrences so typing
/// past a dismissed sigil does not immediately reopen the popup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriggerStateMachine {
    dismissed: Option<DismissedTrigger>,
    dismiss_sequence: u64,
}

impl TriggerStateMachine {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dismissed: None,
            dismiss_sequence: 0,
        }
    }

    /// Monotonic counter incremented each time the user dismisses a trigger
    /// with `Esc`.
    #[cfg(test)]
    #[must_use]
    pub const fn dismiss_sequence(&self) -> u64 {
        self.dismiss_sequence
    }

    /// Records that the user dismissed `active` via `Esc`.
    pub const fn dismiss(&mut self, active: &TriggerMatch) {
        self.dismissed = Some(DismissedTrigger {
            kind: active.kind,
            trigger_byte: active.trigger_byte,
        });
        self.dismiss_sequence = self.dismiss_sequence.wrapping_add(1);
    }

    /// Clears dismissal memory (for example on session reset or prompt clear).
    pub const fn reset(&mut self) {
        self.dismissed = None;
    }

    /// Evaluates whether `text` at `caret_byte` currently activates a trigger,
    /// respecting `existing_token_ranges` and `Esc` dismissal memory.
    pub fn evaluate(
        &mut self,
        text: &str,
        caret_byte: usize,
        existing_token_ranges: &[Range<usize>],
    ) -> Option<TriggerMatch> {
        let candidate = detect_trigger(text, caret_byte, existing_token_ranges);
        match (&self.dismissed, &candidate) {
            (Some(dismissed), Some(found))
                if dismissed.kind == found.kind
                    && dismissed.trigger_byte == found.trigger_byte =>
            {
                None
            }
            (Some(_), _) => {
                // Caret moved away, trigger deleted, or a new trigger started.
                self.dismissed = None;
                candidate
            }
            (None, _) => candidate,
        }
    }
}

/// Stateless trigger detector at `caret_byte`.
#[must_use]
pub fn detect_trigger(
    text: &str,
    caret_byte: usize,
    existing_token_ranges: &[Range<usize>],
) -> Option<TriggerMatch> {
    let caret = clamp_to_char_boundary(text, caret_byte);
    if caret == 0 || caret > text.len() {
        return None;
    }
    if existing_token_ranges
        .iter()
        .any(|range| caret > range.start && caret <= range.end)
    {
        return None;
    }

    let prefix = &text[..caret];
    if inside_code_context(prefix) {
        return None;
    }

    // Scan backward within the current non-whitespace / non-token segment.
    // A `/` inside an `@path/to/file` or `$path/to/file` mention is a path
    // separator rather than a slash command trigger, so keep scanning past `/`
    // to prefer an enclosing `@` or `$` trigger in the same segment.
    let mut slash_candidate: Option<usize> = None;
    let mut trigger: Option<(TriggerKind, usize)> = None;
    for (idx, ch) in prefix.char_indices().rev() {
        if ch.is_whitespace() {
            break;
        }
        // Stop if we walk into an already-committed inline token.
        if existing_token_ranges
            .iter()
            .any(|range| idx >= range.start && idx < range.end)
        {
            break;
        }
        match ch {
            '@' => {
                trigger = Some((TriggerKind::Mention, idx));
                break;
            }
            '$' => {
                trigger = Some((TriggerKind::DollarAlias, idx));
                break;
            }
            '/' if slash_candidate.is_none() => {
                slash_candidate = Some(idx);
            }
            _ => {}
        }
    }

    let (kind, trigger_byte) = match trigger {
        Some(found) => found,
        None => (TriggerKind::Slash, slash_candidate?),
    };
    if inside_code_context(&text[..trigger_byte]) {
        return None;
    }
    let sigil_len = kind.sigil().len_utf8();
    let query = &text[trigger_byte + sigil_len..caret];
    let char_before = text[..trigger_byte].chars().next_back();
    let token_start = text[..trigger_byte]
        .char_indices()
        .rev()
        .take_while(|(_, ch)| !ch.is_whitespace())
        .last()
        .map_or(trigger_byte, |(idx, _)| idx);
    let current_word = &text[token_start..caret];

    let allowed = match kind {
        TriggerKind::Mention => {
            allow_mention_trigger(char_before, current_word)
        }
        TriggerKind::Slash => {
            allow_slash_trigger(char_before, current_word, query)
        }
        TriggerKind::DollarAlias => {
            allow_dollar_trigger(text, trigger_byte, char_before, query)
        }
    };
    if !allowed {
        return None;
    }

    let at_prompt_start = text[..trigger_byte].trim().is_empty()
        && existing_token_ranges
            .iter()
            .all(|range| range.start >= trigger_byte);

    Some(TriggerMatch {
        kind,
        trigger_byte,
        replace_range: trigger_byte..caret,
        query: query.to_owned(),
        at_prompt_start,
    })
}

fn clamp_to_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Returns `true` when `prefix` ends inside an unclosed fenced code block
/// (` ``` `) or unclosed inline code span (`` ` ``).
const fn inside_code_context(prefix: &str) -> bool {
    let mut in_fence = false;
    let mut in_inline_code = false;
    let bytes = prefix.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let mut ticks = 0;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            if ticks >= 3 && !in_inline_code {
                in_fence = !in_fence;
            } else if !in_fence && ticks == 1 {
                in_inline_code = !in_inline_code;
            }
            i += ticks;
            continue;
        }
        i += 1;
    }
    in_fence || in_inline_code
}

/// Allows `@` at start-of-input, after whitespace, after CJK / non-ASCII
/// characters (no-space CJK typing), or after opening punctuation, while
/// blocking email addresses (`alice@example.com`) and ASCII identifiers.
fn allow_mention_trigger(
    char_before: Option<char>,
    current_word: &str,
) -> bool {
    if current_word.contains("://") {
        return false;
    }
    match char_before {
        Some(ch) if ch.is_whitespace() => true,
        Some(ch) if !ch.is_ascii() => true,
        None
        | Some(
            '(' | '[' | '{' | '<' | ',' | ';' | ':' | '"' | '\'' | '!' | '?',
        ) => true,
        Some(_) => false,
    }
}

/// Allows `/` at start-of-input, after whitespace, or immediately after CJK /
/// non-ASCII characters (`使用/总结`), while suppressing URLs (`https://...`),
/// relative/Windows paths (`./foo`, `src/main.rs`, `C:/work`), and deep Unix
/// paths (`/usr/local/bin`).
fn allow_slash_trigger(
    char_before: Option<char>,
    current_word: &str,
    query: &str,
) -> bool {
    if current_word.contains("://")
        || current_word.contains('\\')
        || query.contains('/')
    {
        return false;
    }
    match char_before {
        Some(ch) if ch.is_whitespace() => true,
        Some(ch) if !ch.is_ascii() => true,
        None | Some('(' | '[' | '{' | ',' | ';') => true,
        Some(_) => false,
    }
}

/// Allows optional `$` mention alias while suppressing currency (`$100`,
/// `$3.50`), escaped `\$`, display LaTeX (`$$...$$`), inline LaTeX math
/// (`$x + y$`, `$\alpha$`), and ASCII identifiers (`foo$bar`).
fn allow_dollar_trigger(
    text: &str,
    trigger_byte: usize,
    char_before: Option<char>,
    query: &str,
) -> bool {
    let prefix_ok = match char_before {
        Some(ch) if ch.is_whitespace() => true,
        Some(ch) if !ch.is_ascii() => true,
        None | Some('(' | '[' | '{' | ',' | ';' | ':') => true,
        Some(_) => false,
    };
    if !prefix_ok {
        return false;
    }
    // Require at least one query char for `$` so typing currency (`$100`) or
    // bare `$` never flashes a mention popover.
    if query.is_empty() || query.starts_with('$') {
        return false;
    }
    // Reject currency amounts (`$100`, `$0.5`, `$-5`, `$+5`) and LaTeX (`\`,
    // `^`, `{`, `}`, `=`, `+`, `*`).
    if let Some(first) = query.chars().next()
        && (first.is_ascii_digit() || matches!(first, '.' | '+' | '-' | '\\'))
    {
        return false;
    }
    if query
        .chars()
        .any(|ch| matches!(ch, '\\' | '^' | '{' | '}' | '=' | '+' | '*' | '$'))
    {
        return false;
    }
    // Reject if an unclosed prior `$` on the same line indicates closing a
    // LaTeX math span (`$x$`).
    let line_start = text[..trigger_byte].rfind('\n').map_or(0, |idx| idx + 1);
    let line_prefix = &text[line_start..trigger_byte];
    let prior_unescaped_dollars = count_unescaped_dollars(line_prefix);
    prior_unescaped_dollars.is_multiple_of(2)
}

const fn count_unescaped_dollars(segment: &str) -> usize {
    let bytes = segment.as_bytes();
    let mut count = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if bytes[i] == b'$' {
            count += 1;
        }
        i += 1;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_cjk_no_space_triggers_for_mention_slash_and_dollar() {
        let mut machine = TriggerStateMachine::new();

        let zh_mention = "帮我看看@季度报告";
        let m = machine
            .evaluate(zh_mention, zh_mention.len(), &[])
            .expect("CJK no-space @ must trigger");
        assert_eq!(m.kind, TriggerKind::Mention);
        assert_eq!(m.query, "季度报告");
        assert_eq!(&zh_mention[m.replace_range], "@季度报告");

        let zh_slash = "请用/总结";
        let s = machine
            .evaluate(zh_slash, zh_slash.len(), &[])
            .expect("CJK no-space / must trigger");
        assert_eq!(s.kind, TriggerKind::Slash);
        assert_eq!(s.query, "总结");
        assert_eq!(&zh_slash[s.replace_range], "/总结");

        let zh_dollar = "引用$周报";
        let d = machine
            .evaluate(zh_dollar, zh_dollar.len(), &[])
            .expect("CJK no-space $ must trigger");
        assert_eq!(d.kind, TriggerKind::DollarAlias);
        assert_eq!(d.query, "周报");
    }

    #[test]
    fn suppresses_urls_paths_emails_currency_latex_and_code_blocks() {
        let cases = [
            "alice@example.com",
            "https://example.com/docs",
            "http://localhost:3000/api",
            "src/main.rs",
            "./scripts/check.mjs",
            "../Cargo.toml",
            "C:\\Users\\demo\\file.txt",
            "budget is $100",
            "cost $3.50 today",
            "display $$x^2$$",
            "math $\\alpha",
            "inline $x+y",
            "inline $x + y $",
            "closing $a$ then $",
            "escaped \\$var",
            "check `foo @bar`",
            "check `@bar",
            "```rust\nlet x = @bar",
            "```bash\n/review",
        ];
        for text in cases {
            let mut machine = TriggerStateMachine::new();
            assert_eq!(
                machine.evaluate(text, text.len(), &[]),
                None,
                "false-positive trigger fired on {text:?}"
            );
        }

        // After closing inline code or fenced code block, triggers work again.
        let after_inline = "see `code` @spec";
        let mut machine = TriggerStateMachine::new();
        let found = machine
            .evaluate(after_inline, after_inline.len(), &[])
            .expect("trigger after closed inline code must work");
        assert_eq!(found.kind, TriggerKind::Mention);
        assert_eq!(found.query, "spec");

        let after_fence = "```\ncode\n```\n/review";
        let found_fence = machine
            .evaluate(after_fence, after_fence.len(), &[])
            .expect("trigger after closed code fence must work");
        assert_eq!(found_fence.kind, TriggerKind::Slash);
        assert_eq!(found_fence.query, "review");
    }

    #[test]
    fn esc_dismissal_memory_suppresses_same_trigger_and_resets_on_new_trigger()
    {
        let mut machine = TriggerStateMachine::new();
        let t1 = "hello @sp";
        let m1 = machine
            .evaluate(t1, t1.len(), &[])
            .expect("initial trigger");
        assert_eq!(machine.dismiss_sequence(), 0);

        machine.dismiss(&m1);
        assert_eq!(machine.dismiss_sequence(), 1);

        // Continuing to type on the same dismissed trigger stays suppressed.
        let t2 = "hello @spec";
        assert_eq!(machine.evaluate(t2, t2.len(), &[]), None);

        // Separating with space clears dismissal memory.
        let t3 = "hello @spec ";
        assert_eq!(machine.evaluate(t3, t3.len(), &[]), None);

        // A new `@` later triggers normally.
        let t4 = "hello @spec @plan";
        let m4 = machine
            .evaluate(t4, t4.len(), &[])
            .expect("fresh trigger after space must activate");
        assert_eq!(m4.kind, TriggerKind::Mention);
        assert_eq!(m4.query, "plan");
    }

    #[test]
    fn ignores_caret_inside_existing_inline_token_range() {
        let mut machine = TriggerStateMachine::new();
        let text = "see @spec.md";
        assert_eq!(
            machine.evaluate(text, text.len(), std::slice::from_ref(&(4..12))),
            None
        );
    }

    #[test]
    fn tracks_slash_prompt_start_and_preserves_at_subdir_paths() {
        let mut machine = TriggerStateMachine::new();
        let lead = "/new";
        let m_lead = machine
            .evaluate(lead, lead.len(), &[])
            .expect("leading /new");
        assert_eq!(m_lead.kind, TriggerKind::Slash);
        assert!(m_lead.at_prompt_start);

        let spaced_lead = "   /";
        let m_spaced = machine
            .evaluate(spaced_lead, spaced_lead.len(), &[])
            .expect("whitespace-only leading /");
        assert!(m_spaced.at_prompt_start);

        let mid_zh = "请用/总结";
        let m_mid = machine
            .evaluate(mid_zh, mid_zh.len(), &[])
            .expect("mid-text CJK slash");
        assert_eq!(m_mid.kind, TriggerKind::Slash);
        assert!(!m_mid.at_prompt_start);

        // A preceding inline token disqualifies at_prompt_start.
        let after_tok = "\u{fffc} /new";
        let tok_len = '\u{fffc}'.len_utf8();
        let m_after_tok = machine
            .evaluate(
                after_tok,
                after_tok.len(),
                std::slice::from_ref(&(0..tok_len)),
            )
            .expect("slash after token");
        assert!(!m_after_tok.at_prompt_start);

        // Multiline second-line `/` is NOT at_prompt_start.
        let multiline = "line1\n/new";
        let m_multi = machine
            .evaluate(multiline, multiline.len(), &[])
            .expect("second-line slash");
        assert_eq!(m_multi.kind, TriggerKind::Slash);
        assert!(!m_multi.at_prompt_start);

        // False-positive path/email/currency/URL inputs stay suppressed.
        for suppressed in [
            "alice@foo/bar",
            "$100/month",
            "https://a.b/@c/d",
            "/usr/local/bin",
            "//foo",
        ] {
            assert_eq!(
                machine.evaluate(suppressed, suppressed.len(), &[]),
                None,
                "must suppress {suppressed:?}"
            );
        }

        // `/` inside `@subdir/file` stays a Mention trigger.
        for (input, expected_query) in [
            ("@src/", "src/"),
            ("@src/nested/main.rs", "src/nested/main.rs"),
            ("帮我看看@文档/季度报告.md", "文档/季度报告.md"),
        ] {
            let m = machine
                .evaluate(input, input.len(), &[])
                .unwrap_or_else(|| panic!("expected mention for {input:?}"));
            assert_eq!(m.kind, TriggerKind::Mention);
            assert_eq!(m.query, expected_query);
        }
    }
}
