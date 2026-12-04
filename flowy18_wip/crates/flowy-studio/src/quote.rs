//! Shared message-quote protocol, excerpt normalization, `ActiveQuote <->
//! PromptQuote` conversion, and legacy quote header parsing.

use std::path::PathBuf;

use flowy_agent::{
    AttachmentReference, PromptQuote, PromptQuoteRole, PromptSubmission,
};
use flowy_i18n::I18n;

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
pub fn summarize_attachments(
    atts: &[AttachmentReference],
    i18n: &I18n,
) -> Option<String> {
    let imgs = atts
        .iter()
        .filter(|a| crate::media::is_image_attachment(a))
        .count();
    let files = atts.len().saturating_sub(imgs);
    let mut parts = Vec::with_capacity(2);
    if imgs == 1 {
        parts.push(i18n.t("chat.quote_image_one"));
    } else if imgs > 1 {
        parts.push(
            i18n.tf("chat.quote_images_count", &[("n", &imgs.to_string())]),
        );
    }
    if files > 0 {
        parts.push(
            i18n.tf("chat.file_changes", &[("count", &files.to_string())]),
        );
    }
    (!parts.is_empty()).then(|| parts.join(" \u{00b7} "))
}

#[must_use]
pub fn build_quote_from_user_line(
    raw_text: &str,
    message_id: Option<&str>,
    submission: Option<&PromptSubmission>,
    i18n: &I18n,
) -> ActiveQuote {
    let body = strip_leading_skill_commands(&clean_user_message_body(
        raw_text, submission,
    ));
    let atts = submission.map_or(&[][..], |s| s.attachments.as_slice());
    let summary = summarize_attachments(atts, i18n);
    let preview_image = atts
        .iter()
        .find(|a| {
            crate::media::is_image_attachment(a)
                && crate::media::supports_raster_thumbnail(&a.path, &a.mime)
        })
        .map(|a| a.path.clone());

    let (excerpt, attachment_summary) = if !body.is_empty() {
        (make_quote_excerpt(&body), summary)
    } else if let Some(s) = summary {
        (make_quote_excerpt(&s), None)
    } else {
        let fb = submission
            .map(|sub| {
                sub.skills
                    .iter()
                    .map(|s| {
                        format!(
                            "/{}",
                            trimmed_opt(Some(&s.display_label))
                                .unwrap_or_else(|| s.skill_id.clone())
                        )
                    })
                    .chain(
                        sub.references
                            .iter()
                            .map(flowy_agent::ContextReference::summary_label),
                    )
                    .filter(|l| !l.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(" \u{00b7} ")
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| raw_text.to_owned());
        (make_quote_excerpt(&fb), None)
    };
    ActiveQuote {
        role: QuoteRole::User,
        excerpt,
        source_message_id: trimmed_opt(message_id),
        attachment_summary,
        preview_image,
    }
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
    use super::*;
    use flowy_agent::{ContextReference, SkillInvocationRef};
    use flowy_i18n::Locale;
    use std::path::Path;

    fn i18n(l: Locale) -> I18n {
        let mut i = I18n::embedded("Flowy");
        i.set_locale(l);
        i
    }

    fn att(name: &str, mime: &str, staged: bool) -> AttachmentReference {
        AttachmentReference {
            path: PathBuf::from(format!("C:/tmp/{name}")),
            mime: mime.into(),
            display_name: name.into(),
            byte_len: 1024,
            staged,
        }
    }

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
    fn builds_structured_user_quote_with_media_summary_and_dual_locale() {
        let mut s = sub("/skill:flowy/code-review Please review header");
        s.display_text = Some("/Code Review Please review header".into());
        s.skills.push(SkillInvocationRef {
            skill_id: "flowy/code-review".into(),
            display_label: "Code Review".into(),
        });
        s.references.push(ContextReference::WorkspaceFile {
            path: PathBuf::from("src/header.rs"),
            display_label: Some("header.rs".into()),
            is_dir: false,
        });
        s.attachments = vec![
            att("s1.png", "image/png", true),
            att("s2.webp", "image/webp", true),
            att("spec.pdf", "application/pdf", false),
        ];
        for l in [Locale::En, Locale::ZhCn] {
            let q = build_quote_from_user_line(
                &s.text,
                Some("msg-42"),
                Some(&s),
                &i18n(l),
            );
            assert_eq!(
                (q.role, q.excerpt.as_str()),
                (QuoteRole::User, "Please review header")
            );
            assert_eq!(q.source_message_id.as_deref(), Some("msg-42"));
            assert_eq!(
                q.preview_image.as_deref(),
                Some(Path::new("C:/tmp/s1.png"))
            );
            let sum = q.attachment_summary.as_deref().expect("sum");
            assert!(
                !sum.contains("chat.")
                    && !sum.contains('{')
                    && sum.contains('2')
                    && sum.contains('1')
            );
            assert_eq!(ActiveQuote::from_prompt_quote(&q.to_prompt_quote()), q);
        }
        let mut img_only = sub("");
        img_only
            .attachments
            .push(att("hero.png", "image/png", true));
        for (l, exp) in [(Locale::En, "1 image"), (Locale::ZhCn, "1 张图片")]
        {
            let q = build_quote_from_user_line(
                "",
                Some("m1"),
                Some(&img_only),
                &i18n(l),
            );
            assert_eq!((q.excerpt.as_str(), q.attachment_summary), (exp, None));
            assert_eq!(
                q.preview_image.as_deref(),
                Some(Path::new("C:/tmp/hero.png"))
            );
        }
    }

    #[test]
    fn legacy_json_quote_only_dedup_and_raster_preview_preference() {
        let p: ActiveQuote =
            serde_json::from_str(r#"{"role":"assistant","excerpt":"Reply"}"#)
                .expect("json");
        assert_eq!(p, ActiveQuote::plain(QuoteRole::Assistant, "Reply"));

        let mut q_only = sub("");
        q_only.quote = Some(PromptQuote {
            role: PromptQuoteRole::Assistant,
            excerpt: "Summary".into(),
            source_message_id: Some("m1".into()),
            attachment_summary: None,
            preview_image: None,
        });
        assert_eq!(clean_user_message_body("> Summary", Some(&q_only)), "");

        let mut mixed = sub("Compare assets");
        mixed.attachments = vec![
            att("diagram.svg", "image/svg+xml", false),
            att("shot.png", "image/png", true),
        ];
        let q = build_quote_from_user_line(
            &mixed.text,
            Some("m2"),
            Some(&mixed),
            &i18n(Locale::En),
        );
        assert_eq!(q.attachment_summary.as_deref(), Some("2 images"));
        assert_eq!(
            q.preview_image.as_deref(),
            Some(Path::new("C:/tmp/shot.png"))
        );
    }
}
