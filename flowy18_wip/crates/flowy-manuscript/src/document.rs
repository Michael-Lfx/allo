//! Source buffer, outline, and `@` speaker completion.
//!
//! `base_hash` is the content hash of the text last loaded or saved. A mismatch
//! against a dirty buffer is a conflict, not a line merge.

use flowy_creation::{BlockLine, content_hash, parse_chapter, parse_episode};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManuscriptBuffer {
    text: String,
    base_hash: String,
    dirty: bool,
    overwrite: bool,
    preserved: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskNotice {
    Unchanged,
    Reloaded,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveRequest {
    pub text: String,
    pub base_hash: String,
    pub overwrite: bool,
    pub preserved: Option<String>,
}

impl ManuscriptBuffer {
    #[must_use]
    pub fn load(text: impl Into<String>) -> Self {
        let text = text.into();
        let base_hash = content_hash(&text);
        Self {
            text,
            base_hash,
            dirty: false,
            overwrite: false,
            preserved: None,
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn base_hash(&self) -> &str {
        &self.base_hash
    }

    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    #[must_use]
    pub const fn shows_conflict(&self) -> bool {
        self.preserved.is_some() && !self.overwrite
    }

    pub fn edit(&mut self, next: &str) {
        if next == self.text {
            return;
        }
        self.text = next.to_string();
        self.dirty = content_hash(&self.text) != self.base_hash;
        if !self.dirty {
            self.overwrite = false;
            self.preserved = None;
        }
    }

    pub fn apply_disk(&mut self, latest: &str) -> DiskNotice {
        let hash = content_hash(latest);
        if hash == self.base_hash {
            return DiskNotice::Unchanged;
        }
        if !self.dirty {
            self.text = latest.to_string();
            self.base_hash = hash;
            self.overwrite = false;
            self.preserved = None;
            return DiskNotice::Reloaded;
        }
        self.preserved = Some(latest.to_string());
        self.overwrite = false;
        DiskNotice::Conflict
    }

    #[must_use]
    pub fn adopt(&mut self) -> Option<String> {
        let latest = self.preserved.take()?;
        self.base_hash = content_hash(&latest);
        self.dirty = false;
        self.overwrite = false;
        self.text.clone_from(&latest);
        Some(latest)
    }

    pub const fn keep_mine(&mut self) {
        if self.preserved.is_some() {
            self.overwrite = true;
        }
    }

    #[must_use]
    pub fn save_request(&self) -> SaveRequest {
        SaveRequest {
            text: self.text.clone(),
            base_hash: self.base_hash.clone(),
            overwrite: self.overwrite,
            preserved: self.preserved.clone(),
        }
    }

    pub fn confirm_saved(&mut self) {
        self.base_hash = content_hash(&self.text);
        self.dirty = false;
        self.overwrite = false;
        self.preserved = None;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub title: String,
    pub anchor: Option<String>,
}

#[must_use]
pub fn outline(text: &str) -> Vec<OutlineEntry> {
    let episode = parse_episode(text);
    if !episode.episode.scenes.is_empty() {
        return episode
            .episode
            .scenes
            .into_iter()
            .map(|scene| OutlineEntry {
                title: scene.title,
                anchor: scene.anchor,
            })
            .collect();
    }
    let chapter = parse_chapter(text);
    if chapter.title.is_empty() {
        Vec::new()
    } else {
        vec![OutlineEntry {
            title: chapter.title,
            anchor: chapter.id,
        }]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadKind {
    Heading,
    Action,
    Cue,
    Directive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadLine {
    pub kind: ReadKind,
    pub text: String,
}

#[must_use]
pub fn read_lines(text: &str, focus: Option<&str>) -> Vec<ReadLine> {
    let episode = parse_episode(text);
    if episode.episode.scenes.is_empty() {
        let chapter = parse_chapter(text);
        let body = if chapter.body.trim().is_empty() {
            text.to_string()
        } else {
            chapter.body
        };
        return vec![ReadLine {
            kind: ReadKind::Action,
            text: body,
        }];
    }
    let mut lines = Vec::new();
    for scene in &episode.episode.scenes {
        if let Some(focus) = focus
            && scene.anchor.as_deref() != Some(focus)
            && scene.title != focus
        {
            continue;
        }
        lines.push(ReadLine {
            kind: ReadKind::Heading,
            text: scene.title.clone(),
        });
        for block in &scene.blocks {
            for line in &block.lines {
                lines.push(read_line(line));
            }
        }
    }
    lines
}

fn read_line(line: &BlockLine) -> ReadLine {
    match line {
        BlockLine::Action(text) => ReadLine {
            kind: ReadKind::Action,
            text: text.clone(),
        },
        BlockLine::Cue(cue) => {
            let mut text = format!("@{}", cue.speaker);
            if let Some(performance) = &cue.performance {
                text.push('（');
                text.push_str(performance);
                text.push('）');
            }
            text.push('：');
            if let Some(utterance) = &cue.utterance {
                text.push_str(utterance);
            }
            ReadLine {
                kind: ReadKind::Cue,
                text,
            }
        }
        BlockLine::Directive(directive) => ReadLine {
            kind: ReadKind::Directive,
            text: format!("【{}：{}】", directive.kind, directive.body),
        },
    }
}

#[must_use]
pub fn mention_query(text: &str, byte_cursor: usize) -> Option<&str> {
    let cursor = char_boundary(text, byte_cursor);
    let head = &text[..cursor];
    let at = head.rfind('@')?;
    let query = &head[at + '@'.len_utf8()..];
    if query.chars().any(char::is_whitespace) {
        None
    } else {
        Some(query)
    }
}

#[must_use]
pub fn matching_speakers<'a>(
    speakers: &'a [String],
    query: &str,
) -> Vec<&'a str> {
    let query = nfkc(query);
    speakers
        .iter()
        .filter(|speaker| nfkc(speaker).starts_with(&query))
        .map(String::as_str)
        .collect()
}

#[must_use]
pub fn insert_speaker(
    text: &str,
    byte_cursor: usize,
    name: &str,
) -> Option<String> {
    let cursor = char_boundary(text, byte_cursor);
    let head = &text[..cursor];
    let at = head.rfind('@')?;
    let query = &head[at + '@'.len_utf8()..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    let mut next = String::new();
    next.push_str(&text[..at]);
    next.push('@');
    next.push_str(name.trim());
    next.push('：');
    next.push_str(&text[cursor..]);
    Some(next)
}

fn nfkc(text: &str) -> String {
    text.trim().nfkc().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FindHit {
    pub start: usize,
    pub end: usize,
}

#[must_use]
pub fn find_all(text: &str, needle: &str) -> Vec<FindHit> {
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut from = 0_usize;
    while let Some(offset) = text[from..].find(needle) {
        let start = from + offset;
        let end = start + needle.len();
        hits.push(FindHit { start, end });
        from = end;
    }
    hits
}

#[must_use]
pub fn replace_all(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    text.replace(needle, replacement)
}

fn char_boundary(text: &str, cursor: usize) -> usize {
    let mut index = cursor.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}
