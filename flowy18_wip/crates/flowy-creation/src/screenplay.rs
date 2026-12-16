//! Screenplay episodes: scenes, cues, directives, and block hashes.
//!
//! Scene order is derived from the document. Anchors are the stable reference.
//! Parsing never panics and never rewrites the caller's string.

use std::collections::HashSet;

use crate::content_hash::hash_lines;
use crate::front_matter::FrontMatter;
use crate::id::is_scene_id;
use crate::issue::{FormatIssue, IssueCode, IssueLevel};
use crate::text_shape::OwnedText;

pub const FILE_SOFT_LIMIT_BYTES: usize = 200_000;

const KNOWN_HEADERS: &[&str] =
    &["地点", "时间", "内外", "情绪", "梗概", "在场"];
const KNOWN_DIRECTIVES: &[&str] =
    &["转场", "音效", "配乐", "字幕", "插入", "备注"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeDoc {
    source: String,
    front_matter: Option<FrontMatter>,
    front_error: Option<String>,
    pub episode: Episode,
    pub parse_issues: Vec<FormatIssue>,
}

impl EpisodeDoc {
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub const fn front_matter(&self) -> Option<&FrontMatter> {
        self.front_matter.as_ref()
    }

    #[must_use]
    pub fn front_error(&self) -> Option<&str> {
        self.front_error.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    pub scenes: Vec<Scene>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scene {
    pub title: String,
    pub anchor: Option<String>,
    pub headers: Vec<(String, String)>,
    pub blocks: Vec<Block>,
}

impl Scene {
    #[must_use]
    pub fn header_value(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_key, _)| header_key == key)
            .map(|(_, value)| value.as_str())
    }

    #[must_use]
    pub fn source_range(&self) -> Option<SourceRange> {
        let scene_id = self.anchor.clone()?;
        let start_hash = self.blocks.first()?.content_hash.clone();
        let end_hash = self.blocks.last()?.content_hash.clone();
        Some(SourceRange {
            scene_id,
            start_hash,
            end_hash,
            span_hash: span_hash(&self.blocks),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRange {
    pub scene_id: String,
    pub start_hash: String,
    pub end_hash: String,
    /// Hash of every block hash in the covered span. The endpoint hashes locate
    /// the span; this catches an edit in a block between them.
    pub span_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipFreshness {
    Fresh,
    Stale,
}

#[must_use]
pub fn clip_freshness(scene: &Scene, range: &SourceRange) -> ClipFreshness {
    if scene.anchor.as_deref() != Some(range.scene_id.as_str()) {
        return ClipFreshness::Stale;
    }
    let hashes: Vec<&str> = scene
        .blocks
        .iter()
        .map(|block| block.content_hash.as_str())
        .collect();
    let Some(start) = hashes
        .iter()
        .position(|hash| *hash == range.start_hash.as_str())
    else {
        return ClipFreshness::Stale;
    };
    let Some(end) = hashes
        .iter()
        .rposition(|hash| *hash == range.end_hash.as_str())
    else {
        return ClipFreshness::Stale;
    };
    if start > end {
        return ClipFreshness::Stale;
    }
    let covered = &scene.blocks[start..=end];
    if span_hash(covered) == range.span_hash {
        ClipFreshness::Fresh
    } else {
        ClipFreshness::Stale
    }
}

fn span_hash(blocks: &[Block]) -> String {
    let hashes: Vec<String> = blocks
        .iter()
        .map(|block| block.content_hash.clone())
        .collect();
    hash_lines(&hashes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub lines: Vec<BlockLine>,
    pub content_hash: String,
    pub mixes_action_and_cue: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockLine {
    Action(String),
    Cue(Cue),
    Directive(Directive),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub speaker: String,
    pub speaker_id: Option<String>,
    pub performance: Option<String>,
    pub utterance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Directive {
    pub kind: String,
    pub body: String,
}

#[must_use]
pub fn parse_episode(source: &str) -> EpisodeDoc {
    let text = OwnedText::parse(source);
    let mut issues = Vec::new();
    if let Some(message) = text.front_error() {
        issues.push(FormatIssue::new(
            IssueCode::FmParseError,
            IssueLevel::Error,
            message,
        ));
    }
    if text.front_error().is_none() {
        let missing_file_id =
            text.front_matter().and_then(FrontMatter::id).is_none();
        if missing_file_id {
            issues.push(FormatIssue::new(
                IssueCode::IdMissing,
                IssueLevel::AutoFix,
                "文件缺少 id",
            ));
        }
    }
    if source.len() > FILE_SOFT_LIMIT_BYTES {
        issues.push(FormatIssue::new(
            IssueCode::FileTooLong,
            IssueLevel::Warning,
            format!("{} bytes", source.len()),
        ));
    }
    let episode = parse_body(text.body_lines(), &mut issues);
    note_duplicate_anchors(
        &episode,
        text.front_matter().and_then(FrontMatter::id),
        &mut issues,
    );
    EpisodeDoc {
        source: source.to_string(),
        front_matter: text.front_matter().cloned(),
        front_error: text.front_error().map(str::to_string),
        episode,
        parse_issues: issues,
    }
}

#[must_use]
pub fn present_names(scene: &Scene) -> Vec<String> {
    let mut names = Vec::new();
    for block in &scene.blocks {
        for line in &block.lines {
            if let BlockLine::Cue(cue) = line {
                push_unique(&mut names, cue.speaker.clone());
            }
        }
    }
    if let Some(extra) = scene.header_value("在场") {
        for name in split_names(extra) {
            push_unique(&mut names, name);
        }
    }
    names
}

fn parse_body(lines: &[String], issues: &mut Vec<FormatIssue>) -> Episode {
    let mut scenes = Vec::new();
    let mut current: Option<SceneDraft> = None;
    for line in lines {
        if let Some(heading) = scene_heading(line) {
            if let Some(draft) = current.take() {
                scenes.push(finish_scene(draft, issues));
            }
            if heading.anchor.is_none() {
                issues.push(FormatIssue::new(
                    IssueCode::IdMissing,
                    IssueLevel::AutoFix,
                    format!("场次「{}」缺少锚点", heading.title),
                ));
            }
            current = Some(SceneDraft {
                title: heading.title,
                anchor: heading.anchor,
                headers: Vec::new(),
                header_open: true,
                skipped_blank: false,
                body: Vec::new(),
            });
            continue;
        }
        if is_other_heading(line) {
            issues.push(FormatIssue::new(
                IssueCode::HeadingLevel,
                IssueLevel::Warning,
                line.clone(),
            ));
        }
        if let Some(draft) = current.as_mut() {
            push_scene_line(draft, line, issues);
        }
    }
    if let Some(draft) = current.take() {
        scenes.push(finish_scene(draft, issues));
    }
    Episode { scenes }
}

struct SceneHeading {
    title: String,
    anchor: Option<String>,
}

struct SceneDraft {
    title: String,
    anchor: Option<String>,
    headers: Vec<(String, String)>,
    header_open: bool,
    skipped_blank: bool,
    body: Vec<String>,
}

fn scene_heading(line: &str) -> Option<SceneHeading> {
    if line.starts_with("###") {
        return None;
    }
    let rest = line.strip_prefix("## ")?;
    if let Some((title, anchor)) = trailing_anchor(rest) {
        Some(SceneHeading {
            title,
            anchor: Some(anchor),
        })
    } else {
        Some(SceneHeading {
            title: rest.trim_end().to_string(),
            anchor: None,
        })
    }
}

fn trailing_anchor(rest: &str) -> Option<(String, String)> {
    let start = rest.rfind(" {#")?;
    let token = rest.get(start + 1..)?;
    let id = token.strip_prefix("{#")?.strip_suffix('}')?;
    if !is_scene_id(id) {
        return None;
    }
    Some((rest[..start].trim_end().to_string(), id.to_string()))
}

fn is_other_heading(line: &str) -> bool {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes == 2 {
        return false;
    }
    line.chars().nth(hashes) == Some(' ')
}

fn push_scene_line(
    draft: &mut SceneDraft,
    line: &str,
    issues: &mut Vec<FormatIssue>,
) {
    if draft.header_open {
        if line.is_empty() {
            // The format example leaves one blank line between the heading and
            // the header keys. A second blank line, or a blank after a key,
            // ends the header.
            if draft.headers.is_empty() && !draft.skipped_blank {
                draft.skipped_blank = true;
                return;
            }
            draft.header_open = false;
            return;
        }
        if let Some((key, value)) = header_field(line) {
            if !KNOWN_HEADERS.contains(&key.as_str()) {
                issues.push(FormatIssue::new(
                    IssueCode::UnknownHeaderKey,
                    IssueLevel::Warning,
                    key.clone(),
                ));
            }
            draft.headers.push((key, value));
            return;
        }
        draft.header_open = false;
    }
    draft.body.push(line.to_string());
}

fn header_field(line: &str) -> Option<(String, String)> {
    if line.starts_with(['@', '【', '#', '\\']) {
        return None;
    }
    let (key, value) = crate::front_matter::split_key(line)?;
    if key.chars().count() > 32 {
        return None;
    }
    Some((key.to_string(), value.to_string()))
}

fn finish_scene(draft: SceneDraft, issues: &mut Vec<FormatIssue>) -> Scene {
    let blocks = blocks_from(&draft.body, issues);
    if blocks.is_empty() {
        issues.push(FormatIssue::new(
            IssueCode::EmptyScene,
            IssueLevel::Warning,
            draft.title.clone(),
        ));
    }
    Scene {
        title: draft.title,
        anchor: draft.anchor,
        headers: draft.headers,
        blocks,
    }
}

fn blocks_from(lines: &[String], issues: &mut Vec<FormatIssue>) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut current = Vec::new();
    for line in lines {
        if line.is_empty() {
            if !current.is_empty() {
                blocks.push(finish_block(&current, issues));
                current.clear();
            }
            continue;
        }
        current.push(line.clone());
    }
    if !current.is_empty() {
        blocks.push(finish_block(&current, issues));
    }
    blocks
}

fn finish_block(lines: &[String], issues: &mut Vec<FormatIssue>) -> Block {
    let parsed: Vec<BlockLine> =
        lines.iter().map(|line| classify_line(line)).collect();
    let has_action = parsed
        .iter()
        .any(|line| matches!(line, BlockLine::Action(_)));
    let has_cue = parsed.iter().any(|line| matches!(line, BlockLine::Cue(_)));
    let mixes = has_action && has_cue;
    if mixes {
        issues.push(FormatIssue::new(
            IssueCode::MixedBlock,
            IssueLevel::Error,
            "同一块里混排了动作和对白",
        ));
    }
    for line in &parsed {
        if let BlockLine::Directive(directive) = line
            && !KNOWN_DIRECTIVES.contains(&directive.kind.as_str())
        {
            issues.push(FormatIssue::new(
                IssueCode::UnknownDirective,
                IssueLevel::Warning,
                directive.kind.clone(),
            ));
        }
    }
    Block {
        lines: parsed,
        content_hash: hash_lines(lines),
        mixes_action_and_cue: mixes,
    }
}

fn classify_line(raw: &str) -> BlockLine {
    if let Some(escaped) = raw.strip_prefix("\\@") {
        return BlockLine::Action(format!("@{escaped}"));
    }
    if let Some(cue) = parse_cue(raw) {
        return BlockLine::Cue(cue);
    }
    if let Some(directive) = parse_directive(raw) {
        return BlockLine::Directive(directive);
    }
    BlockLine::Action(raw.to_string())
}

fn parse_cue(raw: &str) -> Option<Cue> {
    let rest = raw.strip_prefix('@')?;
    if rest.is_empty() {
        return None;
    }
    let mut chars = rest.chars().peekable();
    let mut speaker = String::new();
    while let Some(ch) = chars.peek().copied() {
        if matches!(ch, '{' | '（' | '(' | '：' | ':') {
            break;
        }
        speaker.push(ch);
        let _ = chars.next();
    }
    let speaker_id = consume_speaker_id(&mut chars);
    let performance = consume_performance(&mut chars);
    let utterance = consume_utterance(&mut chars);
    Some(Cue {
        speaker: speaker.trim().to_string(),
        speaker_id,
        performance,
        utterance,
    })
}

fn consume_speaker_id(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Option<String> {
    if chars.peek().copied() != Some('{') {
        return None;
    }
    let mut token = String::new();
    for ch in chars.by_ref() {
        token.push(ch);
        if ch == '}' {
            break;
        }
    }
    token
        .strip_prefix("{#")
        .and_then(|body| body.strip_suffix('}'))
        .map(str::to_string)
}

fn consume_performance(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Option<String> {
    let open = chars.peek().copied()?;
    let close = match open {
        '（' => '）',
        '(' => ')',
        _ => return None,
    };
    let _ = chars.next();
    let mut hint = String::new();
    for ch in chars.by_ref() {
        if ch == close {
            break;
        }
        hint.push(ch);
    }
    Some(hint)
}

fn consume_utterance(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Option<String> {
    let colon = chars.peek().copied()?;
    if colon != '：' && colon != ':' {
        return None;
    }
    let _ = chars.next();
    Some(chars.collect())
}

fn parse_directive(raw: &str) -> Option<Directive> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix('【')?.strip_suffix('】')?;
    if inner.is_empty() {
        return None;
    }
    let (kind, body) = split_directive(inner);
    Some(Directive { kind, body })
}

fn split_directive(inner: &str) -> (String, String) {
    let ascii = inner.find(':');
    let wide = inner.find('：');
    let Some(index) = (match (ascii, wide) {
        (Some(ascii_at), Some(wide_at)) => Some(ascii_at.min(wide_at)),
        (Some(ascii_at), None) => Some(ascii_at),
        (None, Some(wide_at)) => Some(wide_at),
        (None, None) => None,
    }) else {
        return (inner.to_string(), String::new());
    };
    let Some(colon) = inner[index..].chars().next() else {
        return (inner.to_string(), String::new());
    };
    let kind = inner[..index].trim().to_string();
    let body = inner[index + colon.len_utf8()..].trim().to_string();
    (kind, body)
}

fn note_duplicate_anchors(
    episode: &Episode,
    file_id: Option<&str>,
    issues: &mut Vec<FormatIssue>,
) {
    let mut seen = HashSet::new();
    if let Some(file_id) = file_id {
        let _ = seen.insert(file_id.to_string());
    }
    for scene in &episode.scenes {
        let Some(anchor) = scene.anchor.as_deref() else {
            continue;
        };
        if !seen.insert(anchor.to_string()) {
            issues.push(FormatIssue::new(
                IssueCode::IdDuplicate,
                IssueLevel::AutoFix,
                anchor,
            ));
        }
    }
}

fn split_names(raw: &str) -> Vec<String> {
    raw.split(['、', ',', '，'])
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

fn push_unique(names: &mut Vec<String>, name: String) {
    if name.is_empty() || names.iter().any(|existing| existing == &name) {
        return;
    }
    names.push(name);
}
