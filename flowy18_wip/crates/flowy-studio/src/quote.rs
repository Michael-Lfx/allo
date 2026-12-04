//! Shared message-quote protocol, excerpt normalization, and legacy quote
//! header parsing used across `composer/`, `feed/`, `drawer/`, and `panel/`.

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
}

#[must_use]
pub fn make_quote_excerpt(raw: &str) -> String {
    truncate_quote_excerpt(raw, MAX_QUOTE_CHARS)
}

#[must_use]
pub fn truncate_quote_excerpt(raw: &str, max_chars: usize) -> String {
    let limit = max_chars.max(2);
    let (_, source) = split_quoted_prompt(raw);
    let compact: String =
        source.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        let clamped: String = head.chars().take(limit - 1).collect();
        format!("{clamped}\u{2026}")
    } else {
        head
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
    let Some(quote) = quote.filter(|q| !q.excerpt.trim().is_empty()) else {
        return prompt.to_owned();
    };
    let excerpt = make_quote_excerpt(&quote.excerpt);
    let header =
        format!("{QUOTE_PREFIX}{}: {excerpt}", quote.role.protocol_tag());
    if trimmed.starts_with("/skill:") {
        let (skill_cmd, rest) = match prompt.trim_start().split_once(' ') {
            Some((head, tail)) => (head, tail.trim_start()),
            None => (trimmed, ""),
        };
        if rest.is_empty() {
            format!("{skill_cmd} {header}")
        } else {
            format!("{skill_cmd} {header}\n\n{rest}")
        }
    } else {
        format!("{header}\n\n{prompt}")
    }
}

#[must_use]
pub fn split_quoted_prompt(text: &str) -> (Option<ActiveQuote>, String) {
    let (skill_prefix, rest) = if let Some(after_slash) =
        text.strip_prefix("/skill:")
        && let Some((cmd, tail)) = after_slash.split_once(' ')
        && !cmd.is_empty()
        && tail.starts_with(QUOTE_PREFIX)
    {
        (Some(format!("/skill:{cmd}")), tail)
    } else {
        (None, text)
    };
    let Some(after_marker) = rest.strip_prefix(QUOTE_PREFIX) else {
        return (None, text.to_owned());
    };
    let (header_line, body) =
        if let Some((h, b)) = after_marker.split_once("\n\n") {
            (h, b)
        } else if skill_prefix.is_some() && !after_marker.contains('\n') {
            (after_marker, "")
        } else {
            return (None, text.to_owned());
        };
    let Some((role_raw, excerpt_raw)) = header_line.split_once(": ") else {
        return (None, text.to_owned());
    };
    let Some(role) = QuoteRole::parse_tag(role_raw) else {
        return (None, text.to_owned());
    };
    let excerpt = excerpt_raw.trim();
    if excerpt.is_empty() {
        return (None, text.to_owned());
    }
    let display_body = match skill_prefix {
        Some(skill) if body.trim().is_empty() => skill,
        Some(skill) => format!("{skill} {body}"),
        None => body.to_owned(),
    };
    (
        Some(ActiveQuote {
            role,
            excerpt: excerpt.to_owned(),
        }),
        display_body,
    )
}
