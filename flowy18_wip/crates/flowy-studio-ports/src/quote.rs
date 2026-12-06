//! Shared zero-i18n message-quote protocol, excerpt normalization,
//! `ActiveQuote <-> PromptQuote` conversion, and legacy quote header parsing.

use std::path::PathBuf;

use flowy_agent::{PromptQuote, PromptQuoteRole, PromptSubmission};

const QUOTE_PREFIX: &str = "> \u{275d} ";
const MAX_QUOTE_CHARS: usize = 160;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum QuoteRole {
    User,
    Assistant,
}

impl QuoteRole {
    #[must_use]
    pub const fn protocol_tag(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Assistant => "Flowy",
        }
    }

    fn parse_tag(tag: &str) -> Option<Self> {
        match tag.trim() {
            "User" | "You" => Some(Self::User),
            "Flowy" | "Assistant" => Some(Self::Assistant),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActiveQuote {
    pub role: QuoteRole,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_image: Option<PathBuf>,
}

impl ActiveQuote {
    #[must_use]
    pub fn plain(role: QuoteRole, excerpt: impl Into<String>) -> Self {
        Self {
            role,
            excerpt: excerpt.into(),
            source_message_id: None,
            attachment_summary: None,
            preview_image: None,
        }
    }

    #[must_use]
    pub fn to_prompt_quote(&self) -> PromptQuote {
        PromptQuote {
            role: match self.role {
                QuoteRole::User => PromptQuoteRole::User,
                QuoteRole::Assistant => PromptQuoteRole::Assistant,
            },
            excerpt: make_quote_excerpt(&self.excerpt),
            source_message_id: trimmed_opt(self.source_message_id.as_deref()),
            attachment_summary: trimmed_opt(self.attachment_summary.as_deref()),
            preview_image: self.preview_image.clone(),
        }
    }

    #[must_use]
    pub fn from_prompt_quote(q: &PromptQuote) -> Self {
        Self {
            role: match q.role {
                PromptQuoteRole::User => QuoteRole::User,
                PromptQuoteRole::Assistant => QuoteRole::Assistant,
            },
            excerpt: make_quote_excerpt(&q.excerpt),
            source_message_id: trimmed_opt(q.source_message_id.as_deref()),
            attachment_summary: trimmed_opt(q.attachment_summary.as_deref()),
            preview_image: q.preview_image.clone(),
        }
    }
}

fn trimmed_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[must_use]
pub fn make_quote_excerpt(raw: &str) -> String {
    truncate_quote_excerpt(raw, MAX_QUOTE_CHARS)
}

#[must_use]
pub fn truncate_quote_excerpt(raw: &str, max_chars: usize) -> String {
    let limit = max_chars.max(2);
    let compact: String = split_quoted_prompt(raw)
        .1
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        let cut: String = head.chars().take(limit - 1).collect();
        format!("{cut}\u{2026}")
    } else {
        head
    }
}

#[must_use]
pub fn strip_leading_skill_commands(raw: &str) -> String {
    let mut rest = raw.trim_start();
    while rest.starts_with("/skill:") {
        let Some(ws) = rest.find(char::is_whitespace) else {
            return String::new();
        };
        rest = rest[ws..].trim_start();
    }
    rest.trim().to_owned()
}

#[must_use]
pub fn clean_user_message_body(
    raw_text: &str,
    submission: Option<&PromptSubmission>,
) -> String {
    let Some(sub) = submission else {
        return split_quoted_prompt(raw_text).1;
    };
    let src = if !sub.text.trim().is_empty() {
        sub.text.as_str()
    } else if !sub.skills.is_empty()
        || !sub.references.is_empty()
        || !sub.attachments.is_empty()
        || sub.quote.is_some()
    {
        return String::new();
    } else {
        raw_text
    };
    strip_leading_skill_commands(&split_quoted_prompt(src).1)
}

#[must_use]
pub fn build_quote_from_assistant_line(
    display_text: &str,
    message_id: Option<&str>,
) -> ActiveQuote {
    ActiveQuote {
        role: QuoteRole::Assistant,
        excerpt: make_quote_excerpt(display_text),
        source_message_id: trimmed_opt(message_id),
        attachment_summary: None,
        preview_image: None,
    }
}

#[must_use]
pub fn compose_quoted_prompt(
    quote: Option<&ActiveQuote>,
    prompt: &str,
) -> String {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(q) = quote.filter(|q| !q.excerpt.trim().is_empty()) else {
        return prompt.to_owned();
    };
    let hdr = format!(
        "{QUOTE_PREFIX}{}: {}",
        q.role.protocol_tag(),
        make_quote_excerpt(&q.excerpt)
    );
    if !trimmed.starts_with("/skill:") {
        return format!("{hdr}\n\n{prompt}");
    }
    match prompt.trim_start().split_once(' ') {
        Some((cmd, tail)) if !tail.trim_start().is_empty() => {
            format!("{cmd} {hdr}\n\n{}", tail.trim_start())
        }
        _ => format!("{trimmed} {hdr}"),
    }
}

fn parse_quoted_prompt(text: &str) -> Option<(ActiveQuote, String)> {
    let (skill, rest) = text
        .strip_prefix("/skill:")
        .and_then(|s| s.split_once(' '))
        .filter(|(c, t)| !c.is_empty() && t.starts_with(QUOTE_PREFIX))
        .map_or((None, text), |(c, t)| (Some(format!("/skill:{c}")), t));
    let after = rest.strip_prefix(QUOTE_PREFIX)?;
    let (hdr, body) = after.split_once("\n\n").or_else(|| {
        (skill.is_some() && !after.contains('\n')).then_some((after, ""))
    })?;
    let (role_raw, excerpt_raw) = hdr.split_once(": ")?;
    let (role, excerpt) = (QuoteRole::parse_tag(role_raw)?, excerpt_raw.trim());
    if excerpt.is_empty() {
        return None;
    }
    let display = match skill {
        Some(s) if body.trim().is_empty() => s,
        Some(s) => format!("{s} {body}"),
        None => body.to_owned(),
    };
    Some((ActiveQuote::plain(role, excerpt), display))
}

#[must_use]
pub fn split_quoted_prompt(text: &str) -> (Option<ActiveQuote>, String) {
    parse_quoted_prompt(text)
        .map_or_else(|| (None, text.to_owned()), |(q, b)| (Some(q), b))
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveQuote, QuoteRole, build_quote_from_assistant_line,
        clean_user_message_body, compose_quoted_prompt, split_quoted_prompt,
        strip_leading_skill_commands, truncate_quote_excerpt,
    };
    use flowy_agent::{PromptQuote, PromptQuoteRole, PromptSubmission};

    fn sub(text: &str) -> PromptSubmission {
        PromptSubmission {
            text: text.into(),
            display_text: None,
            skills: Vec::new(),
            references: Vec::new(),
            attachments: Vec::new(),
            quote: None,
        }
    }

    #[test]
    fn strips_leading_skill_commands_without_touching_prose() {
        assert_eq!(strip_leading_skill_commands("/skill:a /skill:b Hi"), "Hi");
        assert_eq!(strip_leading_skill_commands("/skill:only"), "");
        assert_eq!(
            strip_leading_skill_commands("Keep /skill:x"),
            "Keep /skill:x"
        );
    }

    #[test]
    fn legacy_json_quote_only_dedup_and_prompt_quote_roundtrip() {
        let p: ActiveQuote =
            serde_json::from_str(r#"{"role":"assistant","excerpt":"Reply"}"#)
                .expect("json");
        assert_eq!(p, ActiveQuote::plain(QuoteRole::Assistant, "Reply"));
        assert_eq!(ActiveQuote::from_prompt_quote(&p.to_prompt_quote()), p);

        let mut q_only = sub("");
        q_only.quote = Some(PromptQuote {
            role: PromptQuoteRole::Assistant,
            excerpt: "Summary".into(),
            source_message_id: Some("m1".into()),
            attachment_summary: None,
            preview_image: None,
        });
        assert_eq!(clean_user_message_body("> Summary", Some(&q_only)), "");
    }

    #[test]
    fn compose_split_and_assistant_quote_preserve_skill_and_excerpt() {
        let quote = build_quote_from_assistant_line(
            "Line one\n  line two",
            Some(" asst-1 "),
        );
        assert_eq!(quote.role, QuoteRole::Assistant);
        assert_eq!(quote.excerpt, "Line one line two");
        assert_eq!(quote.source_message_id.as_deref(), Some("asst-1"));

        let composed =
            compose_quoted_prompt(Some(&quote), "/skill:flowy/review Check it");
        let (parsed, body) = split_quoted_prompt(&composed);
        assert_eq!(
            parsed,
            Some(ActiveQuote::plain(
                QuoteRole::Assistant,
                "Line one line two"
            ))
        );
        assert_eq!(body, "/skill:flowy/review Check it");
        assert_eq!(truncate_quote_excerpt("abcdef", 5), "abcd\u{2026}");
    }
}
