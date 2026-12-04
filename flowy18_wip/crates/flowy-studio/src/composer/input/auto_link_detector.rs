//! L1 instant URL, local file path, and internal thread/deliverable link pill
//! detection and conversion for `ComposerView`.
//!
//! Strictly local and zero-network: runs ONLY on delimiter (whitespace/newline),
//! paste completion, or editor blur — never mid-word while typing.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

use flowy_agent::ContextReference;
use flowy_ui::{InlineToken, InputContent};

use crate::composer::completion::mention_search::{
    DeliverableMentionSeed, ThreadMentionSeed,
};
use crate::composer::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata,
};
use crate::context_chips::ContextChipKind;

/// Event timing controlling whether a candidate at the very end of the buffer
/// without a trailing whitespace delimiter may be converted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkConversionTrigger {
    Delimiter,
    PasteOrBlur,
}

/// Planned `set_tokens` update produced by [`plan_link_pills`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkPillPlan {
    pub next_content: InputContent,
    pub new_entries: Vec<(String, ComposerTokenMetadata)>,
}

/// Scans `content` for external `https?://` URLs, local file paths, and
/// internal `flowy://` thread/deliverable links, returning an updated
/// [`InputContent`] with identical text when at least one new pill is ready.
#[must_use]
pub fn plan_link_pills(
    content: &InputContent,
    caret_byte: usize,
    trigger: LinkConversionTrigger,
    deliverables: &[DeliverableMentionSeed],
    threads: &[ThreadMentionSeed],
) -> Option<LinkPillPlan> {
    let text = content.text();
    if text.is_empty() {
        return None;
    }

    let existing_spans = content.tokens();
    let code_mask = code_span_mask(text);
    let mut additions: Vec<(
        Range<usize>,
        InlineToken,
        String,
        ComposerTokenMetadata,
    )> = Vec::new();

    for (word_start, word_end) in whitespace_words(text) {
        if trigger == LinkConversionTrigger::Delimiter {
            let followed_by_whitespace = word_end < text.len()
                && text[word_end..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace);
            if !followed_by_whitespace {
                continue;
            }
            if caret_byte > word_start && caret_byte <= word_end {
                continue;
            }
        }

        if overlaps_existing(existing_spans, word_start..word_end) {
            continue;
        }

        let (trimmed, range) =
            trim_wrapping_punctuation(&text[word_start..word_end], word_start);
        if trimmed.is_empty()
            || code_mask.get(range.start).copied().unwrap_or(false)
            || code_mask
                .get(range.end.saturating_sub(1))
                .copied()
                .unwrap_or(false)
        {
            continue;
        }

        if let Some((token_id, meta)) =
            classify_link_candidate(trimmed, deliverables, threads)
        {
            let token =
                ComposerTokenCatalog::build_inline_token(&token_id, &meta);
            additions.push((range, token, token_id, meta));
        }
    }

    if additions.is_empty() {
        return None;
    }

    let mut merged: Vec<(Range<usize>, InlineToken)> = existing_spans
        .iter()
        .map(|span| (span.range(), span.token().clone()))
        .collect();
    let mut new_entries = Vec::with_capacity(additions.len());
    let mut seen_ids: HashSet<String> = HashSet::new();

    for (range, token, token_id, meta) in additions {
        merged.push((range, token));
        if seen_ids.insert(token_id.clone()) {
            new_entries.push((token_id, meta));
        }
    }
    merged.sort_by_key(|(range, _)| range.start);

    let mut next_content = InputContent::new(text.to_owned());
    for (range, token) in merged {
        next_content = next_content.with_token(range, token).ok()?;
    }

    Some(LinkPillPlan {
        next_content,
        new_entries,
    })
}

fn whitespace_words(text: &str) -> Vec<(usize, usize)> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                words.push((s, idx));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start {
        words.push((s, text.len()));
    }
    words
}

fn overlaps_existing(
    spans: &[flowy_ui::InlineTokenSpan],
    range: Range<usize>,
) -> bool {
    spans.iter().any(|span| {
        let existing = span.range();
        existing.start < range.end && existing.end > range.start
    })
}

fn trim_wrapping_punctuation(
    raw: &str,
    base_start: usize,
) -> (&str, Range<usize>) {
    let mut start_off = 0_usize;
    let mut end_off = raw.len();

    while start_off < end_off {
        let rest = &raw[start_off..end_off];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if matches!(
            ch,
            '(' | '['
                | '{'
                | '<'
                | '"'
                | '\''
                | '\u{201c}'
                | '\u{2018}'
                | '\u{300c}'
                | '\u{ff08}'
        ) {
            start_off += ch.len_utf8();
        } else {
            break;
        }
    }

    while start_off < end_off {
        let slice = &raw[start_off..end_off];
        let Some(ch) = slice.chars().next_back() else {
            break;
        };
        let strip = match ch {
            ',' | '.' | ';' | ':' | '!' | '?' | '"' | '\'' | '>' | ']'
            | '}' | '\u{201d}' | '\u{2019}' | '\u{300d}' | '\u{ff09}'
            | '\u{3002}' | '\u{ff0c}' | '\u{ff1b}' | '\u{ff1a}'
            | '\u{ff01}' | '\u{ff1f}' => true,
            ')' => {
                let open_count = slice.bytes().filter(|&b| b == b'(').count();
                let close_count = slice.bytes().filter(|&b| b == b')').count();
                close_count > open_count
            }
            _ => false,
        };
        if strip {
            end_off -= ch.len_utf8();
        } else {
            break;
        }
    }

    (
        &raw[start_off..end_off],
        (base_start + start_off)..(base_start + end_off),
    )
}

fn classify_link_candidate(
    candidate: &str,
    deliverables: &[DeliverableMentionSeed],
    threads: &[ThreadMentionSeed],
) -> Option<(String, ComposerTokenMetadata)> {
    if let Some(internal) =
        classify_internal_link(candidate, deliverables, threads)
    {
        return Some(internal);
    }
    if is_valid_http_url(candidate) {
        let label = compact_url_label(candidate);
        let token_id = format!("url:{candidate}");
        let meta = ComposerTokenMetadata {
            kind: ContextChipKind::ExternalUrl,
            display_label: label.clone(),
            canonical_text: candidate.to_owned(),
            skill: None,
            reference: Some(ContextReference::ExternalUrl {
                url: candidate.to_owned(),
                display_label: Some(label),
            }),
            attachment: None,
        };
        return Some((token_id, meta));
    }
    if is_local_file_path(candidate) {
        let label = path_basename_label(candidate);
        let token_id = format!("file:{candidate}");
        let meta = ComposerTokenMetadata {
            kind: ContextChipKind::WorkspaceFile,
            display_label: label.clone(),
            canonical_text: candidate.to_owned(),
            skill: None,
            reference: Some(ContextReference::WorkspaceFile {
                path: PathBuf::from(candidate),
                display_label: Some(label),
                is_dir: false,
            }),
            attachment: None,
        };
        return Some((token_id, meta));
    }
    None
}

fn classify_internal_link(
    candidate: &str,
    deliverables: &[DeliverableMentionSeed],
    threads: &[ThreadMentionSeed],
) -> Option<(String, ComposerTokenMetadata)> {
    let rest = candidate.strip_prefix("flowy://")?;
    if let Some(id) = rest
        .strip_prefix("thread/")
        .or_else(|| rest.strip_prefix("session/"))
        .map(str::trim)
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        let title = threads
            .iter()
            .find(|item| item.session_id == id)
            .map(|item| item.title.clone())
            .filter(|t| !t.trim().is_empty());
        let label = title.clone().unwrap_or_else(|| id.to_owned());
        return Some((
            format!("thread:{id}"),
            ComposerTokenMetadata {
                kind: ContextChipKind::ConversationThread,
                display_label: label,
                canonical_text: candidate.to_owned(),
                skill: None,
                reference: Some(ContextReference::ConversationThread {
                    session_id: id.to_owned(),
                    title,
                }),
                attachment: None,
            },
        ));
    }
    if let Some(id) = rest
        .strip_prefix("deliverable/")
        .or_else(|| rest.strip_prefix("artifact/"))
        .map(str::trim)
        .filter(|id| !id.is_empty() && !id.contains('/'))
    {
        let display_name = deliverables
            .iter()
            .find(|item| item.artifact_id == id)
            .map(|item| item.display_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| id.to_owned());
        return Some((
            format!("artifact:{id}"),
            ComposerTokenMetadata {
                kind: ContextChipKind::DeliverableArtifact,
                display_label: display_name.clone(),
                canonical_text: candidate.to_owned(),
                skill: None,
                reference: Some(ContextReference::DeliverableArtifact {
                    artifact_id: id.to_owned(),
                    display_name: Some(display_name),
                }),
                attachment: None,
            },
        ));
    }
    None
}

fn is_valid_http_url(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    let Some(after_scheme) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    else {
        return false;
    };
    let host = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split('@')
        .next_back()
        .unwrap_or("");
    let host_no_port = host.split(':').next().unwrap_or("");
    !host_no_port.is_empty()
        && host_no_port != "."
        && host_no_port != ".."
        && !host_no_port.starts_with('.')
        && !host_no_port.ends_with('.')
        && (host_no_port.contains('.') || host_no_port == "localhost")
}

fn compact_url_label(raw: &str) -> String {
    let without_scheme = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("http://"))
        .or_else(|| raw.strip_prefix("HTTPS://"))
        .or_else(|| raw.strip_prefix("HTTP://"))
        .unwrap_or(raw);
    let trimmed = without_scheme.trim_end_matches('/');
    truncate_chars(trimmed, 36)
}

fn is_local_file_path(raw: &str) -> bool {
    if raw.contains("://")
        || raw.starts_with("/skill:")
        || raw.starts_with("//")
    {
        return false;
    }
    let bytes = raw.as_bytes();
    // Windows drive path: `C:\foo\bar` or `C:/foo/bar`
    if bytes.len() >= 4
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
    {
        return !raw[3..].trim_matches(['/', '\\']).is_empty();
    }
    // Explicit relative or home-tilde path: `./a`, `../a`, `~/a`
    for prefix in ["./", "../", ".\\", "..\\", "~/", "~\\"] {
        if let Some(tail) = raw.strip_prefix(prefix) {
            return !tail.trim_matches(['/', '\\']).is_empty();
        }
    }
    // Unix absolute path with at least two segments (e.g. `/Users/alice/doc.md`)
    if let Some(after_root) = raw.strip_prefix('/') {
        let trimmed = after_root.trim_end_matches('/');
        return !trimmed.is_empty()
            && trimmed.contains('/')
            && !trimmed.contains("//");
    }
    false
}

fn path_basename_label(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let base = trimmed
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or(raw);
    truncate_chars(base, 36)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let clamped: String =
            head.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{clamped}\u{2026}")
    } else {
        head
    }
}

fn code_span_mask(text: &str) -> Vec<bool> {
    let bytes = text.as_bytes();
    let mut mask = vec![false; bytes.len()];
    let mut in_fence = false;
    let mut in_inline = false;
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            mask[i] = in_fence || in_inline;
            mask[i + 1] = in_fence || in_inline;
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let mut ticks = 0_usize;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            if ticks >= 3 && !in_inline {
                in_fence = !in_fence;
            } else if !in_fence && ticks == 1 {
                in_inline = !in_inline;
            }
            for flag in &mut mask[i..i + ticks] {
                *flag = true;
            }
            i += ticks;
            continue;
        }
        mask[i] = in_fence || in_inline;
        i += 1;
    }
    mask
}
