//! Studio-side localized user quote builders backed by `flowy-studio-ports`'s
//! pure quote protocol.

use flowy_agent::{AttachmentReference, PromptSubmission};
use flowy_i18n::I18n;

pub use flowy_studio_ports::quote::{
    ActiveQuote, QuoteRole, build_quote_from_assistant_line,
    clean_user_message_body, compose_quoted_prompt, make_quote_excerpt,
    split_quoted_prompt, strip_leading_skill_commands, truncate_quote_excerpt,
};

fn trimmed_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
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

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent::{ContextReference, SkillInvocationRef};
    use flowy_i18n::Locale;
    use std::path::{Path, PathBuf};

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
    fn mixed_attachments_prefer_raster_thumbnail_preview() {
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
