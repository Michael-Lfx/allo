//! Novel chapters and the opus root card.
//!
//! Chapter order is the caller's file order. This parser does not read the
//! directory; [`crate::brief`] does that when it builds a work summary.

use crate::front_matter::FrontMatter;
use crate::text_shape::OwnedText;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusCard {
    pub source: String,
    pub id: Option<String>,
    pub title: String,
    pub genre: String,
    pub logline: String,
    pub tone: String,
    pub front_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterDoc {
    pub source: String,
    pub id: Option<String>,
    pub title: String,
    pub summary: String,
    pub body: String,
    pub char_count: usize,
    pub front_error: Option<String>,
}

#[must_use]
pub fn parse_opus(source: &str) -> OpusCard {
    let text = OwnedText::parse(source);
    let front = text.front_matter();
    OpusCard {
        source: source.to_string(),
        id: front.and_then(FrontMatter::id).map(str::to_string),
        title: scalar(front, "title"),
        genre: scalar(front, "genre"),
        logline: scalar(front, "logline"),
        tone: scalar(front, "tone"),
        front_error: text.front_error().map(str::to_string),
    }
}

#[must_use]
pub fn parse_chapter(source: &str) -> ChapterDoc {
    let text = OwnedText::parse(source);
    let front = text.front_matter();
    let body_lines = text.body_lines();
    ChapterDoc {
        source: source.to_string(),
        id: front.and_then(FrontMatter::id).map(str::to_string),
        title: scalar(front, "title"),
        summary: scalar(front, "summary"),
        body: join_lines(body_lines),
        char_count: count_chars(body_lines),
        front_error: text.front_error().map(str::to_string),
    }
}

fn scalar(front: Option<&FrontMatter>, key: &str) -> String {
    front
        .and_then(|matter| matter.scalar(key))
        .unwrap_or("")
        .to_string()
}

fn join_lines(lines: &[String]) -> String {
    lines.join("\n")
}

fn count_chars(lines: &[String]) -> usize {
    lines
        .iter()
        .flat_map(|line| line.chars())
        .filter(|ch| !ch.is_whitespace())
        .count()
}
